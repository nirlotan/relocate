// Path helpers shared by the screens. Display-only: the core does all real
// path matching.
import type { Os } from "./api";

export function sepOf(os: Os) {
  return os === "windows" ? "\\" : "/";
}
export function trimSep(p: string) {
  if (/^[A-Za-z]:[\\/]?$/.test(p)) return p; // keep "C:\"
  return p.length > 1 ? p.replace(/[\\/]+$/, "") : p;
}
export function basename(p: string) {
  const t = trimSep(p);
  const i = Math.max(t.lastIndexOf("/"), t.lastIndexOf("\\"));
  return i >= 0 ? t.slice(i + 1) : t;
}
export function dirname(p: string) {
  const t = trimSep(p);
  const i = Math.max(t.lastIndexOf("/"), t.lastIndexOf("\\"));
  return i > 0 ? t.slice(0, i) : t.slice(0, i + 1);
}
export function join(os: Os, a: string, b: string) {
  const base = trimSep(a);
  return base.endsWith("/") || base.endsWith("\\") ? base + b : base + sepOf(os) + b;
}
export function segments(p: string) {
  return p.split(/[\\/]/).filter((s, i) => s !== "" || i === 0);
}
export function badName(name: string, os: Os) {
  if (!name.trim()) return "Enter a name.";
  if (/[\\/]/.test(name)) return "A name can't contain slashes.";
  if (os === "windows" && /[<>:"|?*]/.test(name)) return 'Windows names can\'t contain < > : " | ? *';
  if (name === "." || name === "..") return "Choose a real name.";
  return null;
}

/** `~/…` for paths under home, for display. */
export function tildeOf(home: string | undefined) {
  return (p: string) => (home && home.length > 1 && (p === home || p.startsWith(home + "/") || p.startsWith(home + "\\")) ? "~" + p.slice(home.length) : p);
}

/** Split old/new into a shared prefix and the differing tails, by segment. */
export function pathDiff(a: string, b: string, os: Os) {
  const sa = segments(a);
  const sb = segments(b);
  const eq = (x: string, y: string) => (os === "linux" ? x === y : x.toLowerCase() === y.toLowerCase());
  let n = 0;
  while (n < sa.length && n < sb.length && eq(sa[n], sb[n])) n++;
  const sep = sepOf(os);
  const pre = sa.slice(0, n).join(sep);
  return {
    prefix: pre ? pre + sep : "",
    oldTail: sa.slice(n).join(sep),
    newTail: sb.slice(n).join(sep),
  };
}

// ---------------------------------------------------------------- memory

const K_MOVE_INTO = "relocate.moveInto.recent";
const K_PROJECTS = "relocate.projects.recent";
const K_MODE = "relocate.destMode";

function readList(k: string): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(k) ?? "[]");
    return Array.isArray(v) ? v.filter((x) => typeof x === "string") : [];
  } catch {
    return [];
  }
}
function pushList(k: string, p: string, max = 6) {
  const list = [p, ...readList(k).filter((x) => x !== p)].slice(0, max);
  localStorage.setItem(k, JSON.stringify(list));
  return list;
}
function dropFromList(k: string, p: string) {
  const list = readList(k).filter((x) => x !== p);
  localStorage.setItem(k, JSON.stringify(list));
  return list;
}

export const memory = {
  moveInto: () => readList(K_MOVE_INTO),
  rememberMoveInto: (p: string) => pushList(K_MOVE_INTO, p),
  forgetMoveInto: (p: string) => dropFromList(K_MOVE_INTO, p),
  projects: () => readList(K_PROJECTS),
  rememberProject: (p: string) => pushList(K_PROJECTS, p, 5),
  forgetProject: (p: string) => dropFromList(K_PROJECTS, p),
  mode: () => {
    const m = localStorage.getItem(K_MODE);
    return m === "move" || m === "rename" ? m : null;
  },
  rememberMode: (m: string) => localStorage.setItem(K_MODE, m),
};
