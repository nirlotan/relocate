// An editable path field: type or paste a path (with `~`), get folder-name
// completions as you type, and see at once whether the folder exists.
import { useEffect, useId, useRef, useState } from "react";
import { api, type Os, type PathInfo } from "./api";
import { Glyph } from "./icons";
import { sepOf } from "./paths";

export type FieldStatus = "empty" | "checking" | "ok" | "missing" | "file" | "relative";

export function statusOf(text: string, info: PathInfo | null, pending: boolean): FieldStatus {
  if (!text.trim()) return "empty";
  if (pending || !info) return "checking";
  if (!info.absolute) return "relative";
  if (!info.exists) return "missing";
  return info.isDir ? "ok" : "file";
}

const STATUS_TEXT: Record<FieldStatus, string> = {
  empty: "",
  checking: "",
  ok: "Folder found",
  missing: "No such folder",
  file: "That's a file, not a folder",
  relative: "Enter a full path",
};

export function PathField(props: {
  value: string;
  onChange: (text: string) => void;
  /** Called with the checked result whenever the text settles. */
  onInfo?: (info: PathInfo | null) => void;
  onBrowse?: () => void;
  os: Os;
  tilde: (p: string) => string;
  placeholder?: string;
  autoFocus?: boolean;
  /** "missing" is fine for this field (e.g. an old path for repair). */
  allowMissing?: boolean;
  label: string;
}) {
  const { value, onChange, onInfo, os, tilde } = props;
  const id = useId();
  const [info, setInfo] = useState<PathInfo | null>(null);
  const [pending, setPending] = useState(false);
  const [sugs, setSugs] = useState<string[]>([]);
  const [open, setOpen] = useState(false);
  const [hi, setHi] = useState(0);
  const [hasFocus, setHasFocus] = useState(false);
  const focused = useRef(false);
  const seq = useRef(0);
  const inputRef = useRef<HTMLInputElement>(null);

  // validate + complete, debounced
  useEffect(() => {
    const n = ++seq.current;
    if (!value.trim()) {
      setInfo(null);
      setSugs([]);
      setPending(false);
      onInfo?.(null);
      return;
    }
    setPending(true);
    const t = setTimeout(async () => {
      const [i, s] = await Promise.all([
        api.inspectPath(value).catch(() => null),
        focused.current ? api.suggestDirs(value).catch(() => []) : Promise.resolve([] as string[]),
      ]);
      if (n !== seq.current) return;
      setInfo(i);
      setPending(false);
      onInfo?.(i);
      // hide the exact match: it adds nothing to the list
      const shown = s.filter((x) => !i || x.toLowerCase() !== i.path.toLowerCase());
      setSugs(shown);
      setHi(0);
    }, 140);
    return () => clearTimeout(t);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [value]);

  const status = statusOf(value, info, pending);
  const showList = open && sugs.length > 0;
  // while the user is still typing towards a suggestion, don't shout
  const typing = hasFocus && showList;
  const bad = !typing && (status === "file" || status === "relative" || (status === "missing" && !props.allowMissing));
  const shownStatus: FieldStatus = typing && status !== "ok" ? "checking" : status;

  const accept = (p: string, drill: boolean) => {
    onChange(tilde(p) + (drill ? sepOf(os) : ""));
    if (!drill) setOpen(false);
    inputRef.current?.focus();
  };

  const onKey = (e: React.KeyboardEvent<HTMLInputElement>) => {
    if (showList && e.key === "ArrowDown") {
      e.preventDefault();
      setHi((h) => (h + 1) % sugs.length);
    } else if (showList && e.key === "ArrowUp") {
      e.preventDefault();
      setHi((h) => (h - 1 + sugs.length) % sugs.length);
    } else if (showList && e.key === "Tab" && !e.shiftKey) {
      e.preventDefault();
      accept(sugs[hi], true);
    } else if (showList && e.key === "Enter") {
      e.preventDefault();
      accept(sugs[hi], false);
    } else if (e.key === "Escape" && showList) {
      e.preventDefault();
      setOpen(false);
    } else if ((e.metaKey || e.ctrlKey) && e.key.toLowerCase() === "o" && props.onBrowse) {
      e.preventDefault();
      props.onBrowse();
    }
  };

  return (
    <div className={"pathfield" + (bad ? " bad" : "") + (status === "ok" ? " good" : "")}>
      <div className="pathfield-box">
        <Glyph.Folder className="pathfield-glyph" />
        <input
          ref={inputRef}
          id={id}
          aria-label={props.label}
          className="pathfield-input"
          value={value}
          placeholder={props.placeholder}
          spellCheck={false}
          autoCorrect="off"
          autoCapitalize="off"
          autoComplete="off"
          autoFocus={props.autoFocus}
          role="combobox"
          aria-expanded={showList}
          aria-controls={id + "-list"}
          aria-autocomplete="list"
          aria-invalid={bad}
          onFocus={() => {
            focused.current = true;
            setHasFocus(true);
            setOpen(true);
            if (value.trim()) api.suggestDirs(value).then(setSugs).catch(() => {});
          }}
          onBlur={() => {
            focused.current = false;
            setHasFocus(false);
            setTimeout(() => setOpen(false), 120);
          }}
          onChange={(e) => {
            onChange(e.target.value);
            setOpen(true);
          }}
          onKeyDown={onKey}
        />
        <span className={"pathfield-status s-" + shownStatus} aria-live="polite">
          {shownStatus === "checking" && !typing && <span className="spinner" />}
          {shownStatus === "ok" && <Glyph.Check />}
          {bad && <Glyph.Alert size={14} />}
        </span>
        {props.onBrowse && (
          <button type="button" className="pathfield-browse" onClick={props.onBrowse} title="Choose with the folder picker (⌘O)">
            Browse…
          </button>
        )}
      </div>
      {showList && (
        <ul className="suggest" id={id + "-list"} role="listbox">
          {sugs.map((s, i) => (
            <li
              key={s}
              role="option"
              aria-selected={i === hi}
              className={i === hi ? "hi" : ""}
              onMouseDown={(e) => {
                e.preventDefault();
                accept(s, true);
              }}
              onMouseEnter={() => setHi(i)}
            >
              <Glyph.Folder size={14} />
              <span className="suggest-name">{s.split(/[\\/]/).pop()}</span>
              <span className="suggest-path">{tilde(s)}</span>
              {i === hi && <kbd>tab</kbd>}
            </li>
          ))}
        </ul>
      )}
      <div className={"pathfield-hint s-" + shownStatus}>
        {shownStatus !== "missing" || !props.allowMissing ? STATUS_TEXT[shownStatus] : "Not there any more, as expected"}
        {status === "ok" && info && value.trim() !== tilde(info.path) && value.trim() !== info.path && (
          <span className="muted"> · {tilde(info.path)}</span>
        )}
      </div>
    </div>
  );
}
