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
  type PathInfo,
  type Plan,
  type PlatformInfo,
  type Progress,
  type ToolInfo,
} from "./api";
import { Glyph, ToolIcon } from "./icons";
import { PathField } from "./PathField";
import { badName, basename, dirname, join, memory, pathDiff, tildeOf, trimSep } from "./paths";

type Step = "choose" | "destination" | "review" | "progress" | "done" | "history";
type DestMode = "rename" | "move" | "repair";

const FLOW: Step[] = ["choose", "destination", "review", "progress", "done"];
const NAV: { id: Step; label: string; covers: Step[] }[] = [
  { id: "choose", label: "Project", covers: ["choose"] },
  { id: "destination", label: "Destination", covers: ["destination"] },
  { id: "review", label: "Review", covers: ["review"] },
  { id: "progress", label: "Move", covers: ["progress", "done"] },
];

const MODES: { id: DestMode; label: string; hint: string; icon: React.ReactNode }[] = [
  { id: "rename", label: "Rename", hint: "Same folder, new name.", icon: <Glyph.Pencil /> },
  { id: "move", label: "Move into", hint: "Put it inside another folder, on any drive.", icon: <Glyph.FolderOpen /> },
  { id: "repair", label: "Already moved", hint: "You moved it yourself. Only fix the chat history.", icon: <Glyph.Wrench /> },
];

const plural = (n: number, w: string) => `${n} ${w}${n === 1 ? "" : "s"}`;

// ---------------------------------------------------------------- app

export default function App() {
  const [info, setInfo] = useState<PlatformInfo | null>(null);
  const [tools, setTools] = useState<ToolInfo[]>([]);
  const [step, setStep] = useState<Step>("choose");
  const [reached, setReached] = useState<Step>("choose");

  const [project, setProject] = useState("");
  const [projectText, setProjectText] = useState("");
  const [preview, setPreview] = useState<Plan | null>(null);
  const [recentProjects, setRecentProjects] = useState<string[]>([]);
  const [dragOver, setDragOver] = useState(false);

  const [destMode, setDestMode] = useState<DestMode>(memory.mode() ?? "rename");
  const [newName, setNewName] = useState("");
  const [parentText, setParentText] = useState("");
  const [parentInfo, setParentInfo] = useState<PathInfo | null>(null);
  const [moveName, setMoveName] = useState("");
  const [recentParents, setRecentParents] = useState<string[]>(memory.moveInto());
  const [repairText, setRepairText] = useState("");
  const [repairInfo, setRepairInfo] = useState<PathInfo | null>(null);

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
  const tilde = useMemo(() => tildeOf(info?.home), [info?.home]);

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
    // recent projects that still exist
    Promise.all(memory.projects().map((p) => api.inspectPath(p).catch(() => null))).then((r) =>
      setRecentProjects(r.filter((x): x is PathInfo => !!x && x.isDir).map((x) => x.path)),
    );
  }, []);

  const go = useCallback((s: Step) => {
    setError(null);
    setStep(s);
    setReached((r) => (FLOW.indexOf(s) > FLOW.indexOf(r) ? s : r));
  }, []);

  const chooseProject = useCallback(
    async (p: string, fromText = false) => {
      const path = trimSep(p);
      setProject(path);
      if (!fromText) setProjectText(tilde(path));
      setNewName(basename(path));
      setMoveName(basename(path));
      setRepairText("");
      setPlan(null);
      setPreview(null);
      setReached("choose");
      // restore the last "Move into" folder if it still exists
      const saved = memory.moveInto()[0];
      const savedOk = saved ? await api.inspectPath(saved).then((i) => i.isDir).catch(() => false) : false;
      const parent = savedOk && trimSep(saved) !== path ? saved : dirname(path);
      setParentText(tilde(parent));
      // read-only scan to count sessions per tool
      api
        .scan({ old: path, new: path + "-relocate-preview", deepRewrite: false, repair: false, include: null })
        .then(setPreview)
        .catch(() => setPreview(null));
    },
    [tilde],
  );

  // typed project path settles on an existing folder → select it
  const onProjectInfo = useCallback(
    (i: PathInfo | null) => {
      if (i?.isDir && i.path !== project) chooseProject(i.path, true);
      if (!i?.isDir && project) {
        setProject("");
        setPreview(null);
      }
    },
    [project, chooseProject],
  );

  // drag a folder onto the window
  useEffect(() => {
    let un: (() => void) | undefined;
    getCurrentWebview()
      .onDragDropEvent((e) => {
        const t = e.payload.type;
        if (t === "enter" || t === "over") setDragOver(step === "choose" || step === "destination");
        else if (t === "leave") setDragOver(false);
        else if (t === "drop") {
          setDragOver(false);
          if (e.payload.paths.length > 0 && (step === "choose" || step === "destination")) {
            chooseProject(e.payload.paths[0]);
            go("choose");
          }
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

  const pickFolder = async (current: string) => {
    const r = await openDialog({ directory: true, multiple: false, defaultPath: current || info?.home });
    return typeof r === "string" ? r : null;
  };

  const setMode = (m: DestMode) => {
    setDestMode(m);
    if (m !== "repair") memory.rememberMode(m);
  };

  const parent = parentInfo?.isDir ? parentInfo.path : "";
  const target = useMemo(() => {
    if (!project) return "";
    if (destMode === "rename") return newName && !badName(newName, os) ? join(os, dirname(project), newName) : "";
    if (destMode === "move") return parent && moveName && !badName(moveName, os) ? join(os, parent, moveName) : "";
    return project;
  }, [project, destMode, newName, parent, moveName, os]);

  const mapping = useMemo(() => {
    if (destMode === "repair") return { old: repairInfo?.path ?? trimSep(repairText), new: project };
    return { old: project, new: target };
  }, [destMode, repairInfo, repairText, project, target]);

  const destProblem = useMemo(() => {
    if (destMode === "rename") return badName(newName, os) ?? (newName === basename(project) ? "Type a new name." : null);
    if (destMode === "move") {
      if (!parentText.trim()) return "Choose the folder to move it into.";
      if (!parentInfo) return "Checking…";
      if (!parentInfo.isDir) return "The destination folder doesn't exist.";
      if (trimSep(parentInfo.path) === project || parentInfo.path.startsWith(project + (os === "windows" ? "\\" : "/")))
        return "A folder can't be moved into itself.";
      return badName(moveName, os) ?? (target === project ? "That's where the project already is." : null);
    }
    if (!repairText.trim()) return "Enter where the folder used to be.";
    if (repairInfo && !repairInfo.absolute) return "Enter a full path.";
    if (trimSep(mapping.old) === project) return "The old path must differ from where it is now.";
    return null;
  }, [destMode, newName, moveName, parentText, parentInfo, repairText, repairInfo, mapping.old, project, target, os]);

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
      if (destMode === "move" && parent) setRecentParents(memory.rememberMoveInto(parent));
      setRecentProjects(memory.rememberProject(project));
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
      if (plan.options.mode === "move") {
        memory.forgetProject(plan.mapping.old);
        setRecentProjects(memory.rememberProject(plan.mapping.new));
      }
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

  const reset = () => {
    setProject("");
    setProjectText("");
    setPlan(null);
    setPreview(null);
    setReached("choose");
    go("choose");
  };

  const stepNo = (s: Step) => NAV.findIndex((n) => n.covers.includes(s)) + 1;

  return (
    <div className={"shell" + (dragOver ? " dragging" : "")}>
      <aside className="sidebar">
        <div className="titlebar-space" data-tauri-drag-region />
        <div className="brand" data-tauri-drag-region>
          <span className="brand-mark" aria-hidden="true">
            <Glyph.FolderOpen size={16} />
          </span>
          <span className="brand-name">Relocate</span>
        </div>
        <nav aria-label="Steps">
          {NAV.map((n, i) => {
            const current = n.covers.includes(step);
            const done = FLOW.indexOf(reached) > FLOW.indexOf(n.covers[n.covers.length - 1]) || (n.id === "progress" && reached === "done");
            const enabled = !current && n.id !== "progress" && FLOW.indexOf(n.id) <= FLOW.indexOf(reached) && step !== "progress";
            return (
              <button
                key={n.id}
                className={"nav-item" + (current ? " active" : "") + (done ? " done" : "")}
                disabled={!enabled && !current}
                aria-current={current ? "step" : undefined}
                onClick={() => enabled && go(n.id)}
              >
                <span className="nav-num">{done ? <Glyph.Check size={12} /> : i + 1}</span>
                {n.label}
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
            <span className="nav-num">
              <Glyph.Clock size={14} />
            </span>
            History
          </button>
        </nav>
        <div className="sidebar-foot">
          <div className="foot-label">Keeps history for</div>
          <ul className="foot-tools">
            {tools.map((t) => (
              <li key={t.id} className={t.detection.installed ? "" : "off"} title={t.displayName + (t.detection.installed ? "" : " (not installed)")}>
                <ToolIcon id={t.id} size={16} />
                <span>{t.displayName}</span>
                <span className={"dot" + (t.detection.installed ? " on" : "")} />
              </li>
            ))}
          </ul>
          {info?.fakeHome && <div className="badge">Test home: {info.fakeHome}</div>}
        </div>
      </aside>

      <main className="content">
        <div className="titlebar-space" data-tauri-drag-region />
        <div className="page" key={step}>
          {error && (
            <div className="banner error" role="alert">
              <Glyph.Alert />
              <div>{error}</div>
            </div>
          )}

          {step === "choose" && (
            <>
              <PageHead eyebrow={`Step ${stepNo(step)} of 4`} title="Choose a project" lede="The folder you want to move or rename. Its chat history comes along." />
              <div className={"dropzone" + (dragOver ? " over" : "") + (project ? " filled" : "")}>
                <div className="dropzone-art" aria-hidden="true">
                  <Glyph.FolderOpen size={26} />
                </div>
                <div className="dropzone-text">
                  <strong>{dragOver ? "Drop to choose this folder" : project ? basename(project) : "Drop a project folder here"}</strong>
                  <span className="muted">{project ? "Type, paste or browse to pick another." : "Or type or paste its path below. Tab completes folder names."}</span>
                </div>
                <PathField
                  label="Project folder"
                  value={projectText}
                  onChange={setProjectText}
                  onInfo={onProjectInfo}
                  onBrowse={async () => {
                    const p = await pickFolder(project);
                    if (p) chooseProject(p);
                  }}
                  os={os}
                  tilde={tilde}
                  autoFocus
                  placeholder={os === "windows" ? "C:\\Users\\you\\code\\project" : "~/code/project"}
                />
              </div>
              {recentProjects.length > 0 && (
                <Chips
                  label="Recent"
                  items={recentProjects.filter((p) => p !== project)}
                  tilde={tilde}
                  onPick={(p) => chooseProject(p)}
                  onForget={(p) => setRecentProjects(memory.forgetProject(p))}
                />
              )}
              <ToolGrid tools={tools} preview={preview} project={project} />
              <Actions>
                <span />
                <button className="primary" disabled={!project} onClick={() => go("destination")}>
                  Continue <Glyph.Arrow size={14} />
                </button>
              </Actions>
            </>
          )}

          {step === "destination" && (
            <>
              <PageHead eyebrow={`Step ${stepNo(step)} of 4`} title="Where should it go?" />
              <div className="segmented" role="radiogroup" aria-label="Kind of move">
                {MODES.map((m) => (
                  <button
                    key={m.id}
                    role="radio"
                    aria-checked={destMode === m.id}
                    className={destMode === m.id ? "on" : ""}
                    onClick={() => setMode(m.id)}
                  >
                    {m.icon}
                    {m.label}
                  </button>
                ))}
              </div>
              <p className="mode-hint muted">{MODES.find((m) => m.id === destMode)?.hint}</p>

              <div className="form-card">
                {destMode === "rename" && (
                  <Field label="New name">
                    <NameInput value={newName} onChange={setNewName} autoFocus />
                  </Field>
                )}
                {destMode === "move" && (
                  <>
                    <Field label="Move into">
                      <PathField
                        label="Folder to move into"
                        value={parentText}
                        onChange={setParentText}
                        onInfo={setParentInfo}
                        onBrowse={async () => {
                          const p = await pickFolder(parent);
                          if (p) {
                            setParentText(tilde(p));
                            setRecentParents(memory.rememberMoveInto(p));
                          }
                        }}
                        os={os}
                        tilde={tilde}
                        autoFocus
                        placeholder={os === "windows" ? "D:\\code" : "~/code"}
                      />
                    </Field>
                    {recentParents.length > 0 && (
                      <Chips
                        label="Recent"
                        items={recentParents}
                        active={parent}
                        tilde={tilde}
                        onPick={(p) => setParentText(tilde(p))}
                        onForget={(p) => setRecentParents(memory.forgetMoveInto(p))}
                      />
                    )}
                    <Field label="Name">
                      <NameInput value={moveName} onChange={setMoveName} />
                    </Field>
                  </>
                )}
                {destMode === "repair" && (
                  <Field label="Where it used to be">
                    <PathField
                      label="Old location"
                      value={repairText}
                      onChange={setRepairText}
                      onInfo={setRepairInfo}
                      os={os}
                      tilde={tilde}
                      allowMissing
                      autoFocus
                      placeholder={os === "windows" ? "C:\\Users\\you\\old\\location" : "~/old/location"}
                    />
                  </Field>
                )}
              </div>

              {destProblem ? (
                <div className="route route-empty muted">{destProblem}</div>
              ) : (
                <Route from={mapping.old} to={mapping.new} os={os} tilde={tilde} />
              )}

              <Actions>
                <button onClick={() => go("choose")}>Back</button>
                <button className="primary" disabled={!!destProblem || busy} onClick={runScan}>
                  {busy ? (
                    <>
                      <span className="spinner light" /> Checking…
                    </>
                  ) : (
                    <>
                      Review Changes <Glyph.Arrow size={14} />
                    </>
                  )}
                </button>
              </Actions>
            </>
          )}

          {step === "review" && plan && (
            <Review
              plan={plan}
              deep={deep}
              setDeep={setDeep}
              include={include}
              setInclude={setInclude}
              ignoreRunning={ignoreRunning}
              setIgnoreRunning={setIgnoreRunning}
              busy={busy}
              os={os}
              tilde={tilde}
              onRecheck={runScan}
              onMove={runMove}
              onBack={() => go("destination")}
            />
          )}

          {step === "progress" && (
            <>
              <PageHead
                eyebrow="Step 4 of 4"
                title={error ? "The move didn't finish" : progress.phases.includes("Rolling back") ? "Putting everything back…" : "Moving…"}
                lede={error ? "Nothing was left half-done. Every step was reversed." : "Keep the tools closed until this finishes."}
              />
              {plan && <Route from={plan.mapping.old} to={plan.mapping.new} os={os} tilde={tilde} />}
              <ol className="stepper">
                {["Checking", "Backing up", ...(plan?.options.mode === "move" ? ["Moving folder"] : []), "Updating history"].map((ph) => {
                  const idx = progress.phases.indexOf(ph);
                  const last = progress.phases[progress.phases.length - 1];
                  const state = idx < 0 ? "pending" : last === ph && !error ? "running" : "done";
                  return (
                    <li key={ph} className={state}>
                      <span className="stepper-dot">{state === "done" ? <Glyph.Check size={12} /> : state === "running" ? <span className="spinner" /> : null}</span>
                      <span>
                        {ph}
                        {ph === "Moving folder" && progress.copy?.type === "copy" && state === "running" && (
                          <span className="muted">
                            {" "}
                            · {progress.copy.filesDone} of {progress.copy.filesTotal} files copied
                          </span>
                        )}
                      </span>
                    </li>
                  );
                })}
                {progress.phases.includes("Rolling back") && (
                  <li className="done">
                    <span className="stepper-dot">
                      <Glyph.Undo size={12} />
                    </span>
                    Rolled back. Everything is where it was.
                  </li>
                )}
              </ol>
              {progress.step?.type === "step" && !error && (
                <div className="bar-wrap">
                  <div className="bar">
                    <span style={{ width: `${(100 * progress.step.done) / Math.max(1, progress.step.total)}%` }} />
                  </div>
                  <p className="muted small mono ellipsis">{progress.step.summary}</p>
                </div>
              )}
              <Actions>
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
              </Actions>
            </>
          )}

          {step === "done" && report && plan && (
            <>
              <div className="success">
                <span className="success-mark" aria-hidden="true">
                  <Glyph.Check size={26} />
                </span>
                <div>
                  <h1>{plan.options.mode === "repair-only" ? "History repaired" : `${basename(plan.mapping.new)} moved`}</h1>
                  <p className="lede">
                    {report.copied ? "Copied to the other drive and removed from the old one. " : ""}
                    {plural(plan.adapters.reduce((n, a) => n + (a.changeCount > 0 ? a.sessionsFound : 0), 0), "session")} now point to the new place.
                  </p>
                </div>
              </div>
              <Route from={plan.mapping.old} to={plan.mapping.new} os={os} tilde={tilde} />
              <ul className="done-list">
                {plan.adapters
                  .filter((a) => a.changeCount > 0)
                  .map((a) => (
                    <li key={a.id}>
                      <ToolIcon id={a.id} size={20} />
                      <span>{a.displayName}</span>
                      <span className="pill ok">
                        <Glyph.Check size={11} /> {plural(a.sessionsFound, "session")}
                      </span>
                    </li>
                  ))}
              </ul>
              {report.warnings.length > 0 && <Warnings items={report.warnings.map((w) => w.message)} />}
              <Actions>
                <button className="quiet" onClick={() => undo(report.journalId)}>
                  <Glyph.Undo /> Undo This Move
                </button>
                <div className="row">
                  <button onClick={() => api.reveal(plan.mapping.new).catch((e) => setError(errorText(e)))}>
                    {os === "windows" ? "Show in Explorer" : "Reveal in Finder"}
                  </button>
                  <button className="primary" onClick={reset}>
                    Move Another
                  </button>
                </div>
              </Actions>
            </>
          )}

          {step === "history" && (
            <>
              <PageHead title="History" lede="Every move Relocate made. Undo puts the folder and its history back." />
              {history.length === 0 ? (
                <div className="empty">
                  <Glyph.Clock size={22} />
                  <span>No moves yet.</span>
                </div>
              ) : (
                <ul className="history">
                  {history.map((m) => {
                    const d = pathDiff(m.old, m.new, os);
                    return (
                      <li key={m.id}>
                        <div className="history-main">
                          <div className="mono history-route">
                            <span className="muted">{tilde(d.prefix)}</span>
                            <span className="old">{d.oldTail}</span>
                            <Glyph.Arrow size={13} className="muted" />
                            <span className="new">{d.newTail}</span>
                          </div>
                          <div className="muted small">
                            {new Date(m.createdAt).toLocaleString()}
                            {m.mode === "repair-only" ? " · history only" : ""}
                            {m.error ? ` · ${m.error}` : ""}
                          </div>
                        </div>
                        <span className={"pill " + statusTone(m.status)}>{statusLabel(m.status)}</span>
                        {m.status === "committed" && (
                          <button onClick={() => undo(m.id)}>
                            <Glyph.Undo /> Undo
                          </button>
                        )}
                      </li>
                    );
                  })}
                </ul>
              )}
            </>
          )}
        </div>
      </main>
    </div>
  );
}

// ---------------------------------------------------------------- pieces

function PageHead({ eyebrow, title, lede }: { eyebrow?: string; title: string; lede?: string }) {
  return (
    <header className="page-head">
      {eyebrow && <div className="eyebrow">{eyebrow}</div>}
      <h1>{title}</h1>
      {lede && <p className="lede">{lede}</p>}
    </header>
  );
}

function Actions({ children }: { children: React.ReactNode }) {
  return <footer className="actions">{children}</footer>;
}

function Field({ label, children }: { label: string; children: React.ReactNode }) {
  return (
    <div className="field">
      <div className="field-label">{label}</div>
      {children}
    </div>
  );
}

function NameInput({ value, onChange, autoFocus }: { value: string; onChange: (s: string) => void; autoFocus?: boolean }) {
  return (
    <input
      className="text-input"
      value={value}
      onChange={(e) => onChange(e.target.value)}
      spellCheck={false}
      autoCorrect="off"
      autoCapitalize="off"
      autoFocus={autoFocus}
      onFocus={(e) => e.target.select()}
    />
  );
}

function Chips(props: {
  label: string;
  items: string[];
  active?: string;
  tilde: (p: string) => string;
  onPick: (p: string) => void;
  onForget: (p: string) => void;
}) {
  if (props.items.length === 0) return null;
  return (
    <div className="chips">
      <span className="chips-label">{props.label}</span>
      {props.items.map((p) => (
        <span key={p} className={"chip" + (props.active === p ? " on" : "")}>
          <button className="chip-main" onClick={() => props.onPick(p)} title={p}>
            <Glyph.Folder size={13} />
            <span className="chip-name">{basename(p) || p}</span>
            <span className="chip-path">{props.tilde(dirname(p))}</span>
          </button>
          <button className="chip-x" onClick={() => props.onForget(p)} aria-label={`Forget ${p}`} title="Forget">
            <Glyph.X size={10} />
          </button>
        </span>
      ))}
    </div>
  );
}

/** Old and new location, with the part that changes highlighted. */
function Route({ from, to, os, tilde }: { from: string; to: string; os: Os; tilde: (p: string) => string }) {
  const d = pathDiff(from, to, os);
  const pre = tilde(d.prefix);
  return (
    <div className="route" aria-label={`From ${from} to ${to}`}>
      <div className="route-row">
        <span className="route-tag">From</span>
        <span className="mono route-path">
          <span className="muted">{pre}</span>
          <span className="old">{d.oldTail}</span>
        </span>
      </div>
      <div className="route-link" aria-hidden="true">
        <Glyph.ArrowDown size={14} />
      </div>
      <div className="route-row">
        <span className="route-tag accent">To</span>
        <span className="mono route-path">
          <span className="muted">{pre}</span>
          <span className="new">{d.newTail}</span>
        </span>
      </div>
    </div>
  );
}

function ToolGrid({ tools, preview, project }: { tools: ToolInfo[]; preview: Plan | null; project: string }) {
  if (tools.length === 0) return null;
  return (
    <section className="tool-grid" aria-label="Chat history found">
      <div className="section-label">{project ? "History found for this project" : "Tools Relocate updates"}</div>
      <div className="tiles">
        {tools.map((t) => {
          const r = preview?.adapters.find((a) => a.id === t.id);
          const n = r?.sessionsFound ?? 0;
          return (
            <div key={t.id} className={"tile" + (t.detection.installed ? "" : " off") + (n > 0 ? " has" : "")}>
              <ToolIcon id={t.id} size={22} />
              <div className="tile-name">{t.displayName}</div>
              <div className="tile-count">
                {!t.detection.installed ? "Not installed" : !project ? "Ready" : !preview ? <span className="spinner" /> : n > 0 ? plural(n, "session") : "None"}
              </div>
            </div>
          );
        })}
      </div>
    </section>
  );
}

function statusLabel(s: Meta["status"]) {
  switch (s) {
    case "committed":
      return "Completed";
    case "rolled-back":
      return "Rolled back";
    case "failed":
      return "Needs attention";
    case "undone":
      return "Undone";
    case "in-progress":
      return "Interrupted";
  }
}
function statusTone(s: Meta["status"]) {
  return s === "committed" ? "ok" : s === "failed" || s === "in-progress" ? "bad" : "";
}

function Warnings({ items }: { items: string[] }) {
  if (items.length === 0) return null;
  return (
    <ul className="warnings">
      {items.map((w, i) => (
        <li key={i}>
          <Glyph.Alert size={14} />
          <span>{w}</span>
        </li>
      ))}
    </ul>
  );
}

function Switch({ checked, onChange, disabled, label }: { checked: boolean; onChange: (b: boolean) => void; disabled?: boolean; label: string }) {
  return (
    <label className="switch" title={label}>
      <input type="checkbox" role="switch" aria-label={label} checked={checked} disabled={disabled} onChange={(e) => onChange(e.target.checked)} />
      <span className="switch-track" />
    </label>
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
      return `${tilde(k.path)} (${plural(k.hits, "path")})`;
    case "sqlite-update":
      return `${tilde(k.db)} (${plural(k.hits, "value")})`;
    case "late-bound":
      return `${c.summary} (worked out after the move)`;
  }
}

function Review(props: {
  plan: Plan;
  deep: boolean;
  setDeep: (b: boolean) => void;
  include: Record<string, boolean>;
  setInclude: (f: (r: Record<string, boolean>) => Record<string, boolean>) => void;
  ignoreRunning: boolean;
  setIgnoreRunning: (b: boolean) => void;
  busy: boolean;
  os: Os;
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

  const sessions = plan.adapters.filter((a) => a.included).reduce((n, a) => n + a.sessionsFound, 0);
  const changes = plan.changes.length;

  return (
    <>
      <PageHead
        eyebrow="Step 3 of 4"
        title="Review the changes"
        lede={`${plural(sessions, "session")} and ${plural(changes, "change")} across your tools. Everything is backed up first.`}
      />
      <Route from={plan.mapping.old} to={plan.mapping.new} os={props.os} tilde={tilde} />
      {plan.blockers.length > 0 && (
        <div className={"banner " + (blocked ? "error" : "warn")} role="alert">
          <Glyph.Alert />
          <div>
            {plan.blockers.map((b, i) => (
              <div key={i}>{b.message}</div>
            ))}
            {soft.length > 0 && hard.length === 0 && (
              <label className="override">
                <input type="checkbox" checked={ignoreRunning} onChange={(e) => setIgnoreRunning(e.target.checked)} />
                Continue anyway. The command-line tools above may overwrite their history when they exit.
              </label>
            )}
          </div>
        </div>
      )}
      <div className="tool-list">
        {plan.adapters.map((a) => (
          <ToolRow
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
      <div className="option-row">
        <div>
          <div className="option-title">Update paths inside chat transcripts</div>
          <div className="muted small">Links to files in past conversations keep working. Off: only the indexes the tools need to find sessions.</div>
        </div>
        <Switch checked={deep} onChange={setDeep} label="Update paths inside chat transcripts" />
      </div>
      <Actions>
        <div className="row">
          <button onClick={props.onBack}>Back</button>
          <button className="quiet" onClick={props.onRecheck} disabled={busy}>
            {busy ? <span className="spinner" /> : null} Re-check
          </button>
        </div>
        <button className="primary" disabled={blocked || busy} onClick={props.onMove}>
          {plan.options.mode === "repair-only" ? "Repair History" : "Move Project"}
        </button>
      </Actions>
    </>
  );
}

function ToolRow(props: { a: AdapterReport; changes: Change[]; checked: boolean; onToggle: (v: boolean) => void; tilde: (p: string) => string }) {
  const { a, changes, tilde } = props;
  const [open, setOpen] = useState(false);
  const installed = a.detection.installed;
  const status = !installed
    ? "Not installed"
    : !a.included
      ? "Skipped"
      : a.error
        ? "Couldn't be read"
        : changes.length === 0
          ? "Nothing to change"
          : `${plural(a.sessionsFound, "session")} · ${plural(changes.length, "change")}`;
  const tone = !installed || !a.included ? "" : a.error ? "bad" : changes.length > 0 ? "ok" : "";
  return (
    <div className={"tool-row" + (installed ? "" : " off") + (open ? " open" : "")}>
      <div className="tool-row-head">
        <button
          className="tool-row-toggle"
          onClick={() => setOpen(!open)}
          disabled={changes.length === 0}
          aria-expanded={open}
          aria-label={`${open ? "Hide" : "Show"} changes for ${a.displayName}`}
        >
          <Glyph.Chevron className="chev" />
          <ToolIcon id={a.id} size={22} />
          <span className="tool-row-name">{a.displayName}</span>
        </button>
        <span className={"pill " + tone}>{status}</span>
        <Switch checked={props.checked} disabled={!installed} onChange={props.onToggle} label={`Include ${a.displayName}`} />
      </div>
      {open && (
        <ul className="changes mono">
          {changes.map((c, i) => (
            <li key={i}>{changeLine(c, tilde)}</li>
          ))}
        </ul>
      )}
      {a.warnings.length > 0 && <Warnings items={a.warnings.map((w) => w.message)} />}
    </div>
  );
}
