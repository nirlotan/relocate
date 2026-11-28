// Real tool marks (CC0, gilbarbara/logos @ d6960edc, see icons/icons-credits.json)
// and a handful of line glyphs for the interface.
import claudeCode from "./icons/claude-code.svg";
import claude from "./icons/claude-icon.svg";
import codex from "./icons/codex.svg";
import copilot from "./icons/github-copilot.svg";
import vscode from "./icons/visual-studio-code.svg";

const TOOL: Record<string, { src: string; ink?: boolean }> = {
  "claude-code": { src: claudeCode },
  "claude-desktop": { src: claude },
  codex: { src: codex, ink: true },
  vscode: { src: vscode },
  "copilot-cli": { src: copilot, ink: true },
};

export function ToolIcon({ id, size = 20 }: { id: string; size?: number }) {
  const t = TOOL[id];
  if (!t) return <span className="tool-icon" style={{ width: size, height: size }} />;
  return (
    <img
      className={"tool-icon" + (t.ink ? " ink" : "")}
      src={t.src}
      width={size}
      height={size}
      alt=""
      draggable={false}
    />
  );
}

type G = { size?: number; className?: string };
const svg = (size: number, className: string | undefined, children: React.ReactNode) => (
  <svg
    className={"glyph " + (className ?? "")}
    width={size}
    height={size}
    viewBox="0 0 24 24"
    fill="none"
    stroke="currentColor"
    strokeWidth={1.8}
    strokeLinecap="round"
    strokeLinejoin="round"
    aria-hidden="true"
  >
    {children}
  </svg>
);

export const Glyph = {
  Folder: ({ size = 18, className }: G) =>
    svg(size, className, <path d="M3 7.5A2.5 2.5 0 0 1 5.5 5H9l2 2.2h7.5A2.5 2.5 0 0 1 21 9.7v7.8A2.5 2.5 0 0 1 18.5 20h-13A2.5 2.5 0 0 1 3 17.5z" />),
  FolderOpen: ({ size = 18, className }: G) =>
    svg(
      size,
      className,
      <>
        <path d="M3 17.5V7.5A2.5 2.5 0 0 1 5.5 5H9l2 2.2h6.5A2.5 2.5 0 0 1 20 9.7V11" />
        <path d="M3 17.5 5.4 12a2 2 0 0 1 1.8-1.2H21l-2.6 7.2A2.5 2.5 0 0 1 16 20H5.5A2.5 2.5 0 0 1 3 17.5z" />
      </>,
    ),
  Arrow: ({ size = 16, className }: G) => svg(size, className, <path d="M5 12h14m-5-5 5 5-5 5" />),
  ArrowDown: ({ size = 16, className }: G) => svg(size, className, <path d="M12 5v14m-5-5 5 5 5-5" />),
  Check: ({ size = 14, className }: G) => svg(size, className, <path d="m5 12.5 4.5 4.5L19 7.5" />),
  Chevron: ({ size = 14, className }: G) => svg(size, className, <path d="m9 6 6 6-6 6" />),
  Alert: ({ size = 16, className }: G) =>
    svg(
      size,
      className,
      <>
        <path d="M12 3.5 2.8 19.5h18.4z" />
        <path d="M12 10v4.2M12 17.2v.1" />
      </>,
    ),
  Clock: ({ size = 16, className }: G) =>
    svg(
      size,
      className,
      <>
        <circle cx="12" cy="12" r="8.5" />
        <path d="M12 7.5V12l3 2" />
      </>,
    ),
  Undo: ({ size = 14, className }: G) =>
    svg(
      size,
      className,
      <>
        <path d="M9 14 4 9l5-5" />
        <path d="M4 9h10.5a5.5 5.5 0 0 1 0 11H11" />
      </>,
    ),
  X: ({ size = 12, className }: G) => svg(size, className, <path d="M6 6l12 12M18 6 6 18" />),
  Pencil: ({ size = 16, className }: G) =>
    svg(
      size,
      className,
      <>
        <path d="M4 20h4L19 9a2.1 2.1 0 0 0-4-4L4 16z" />
        <path d="m13.5 6.5 4 4" />
      </>,
    ),
  Wrench: ({ size = 16, className }: G) =>
    svg(size, className, <path d="M14.7 6.3a4 4 0 0 0-5.4 5.2L4 16.8V20h3.2l5.3-5.3a4 4 0 0 0 5.2-5.4l-2.5 2.5-2.6-.6-.6-2.6z" />),
};
