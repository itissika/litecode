import {
  useEffect,
  useMemo,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";

import { WorkspaceList } from "../../components/WorkspaceList";
import i18n from "../../i18n";
import { useUnreadStore } from "../../stores/unreadStore";
import { useWorkspaceBadgesStore } from "../../stores/workspaceBadges";
import { getPanelIcon } from "../tabs/icons";

/** Drawer state lives outside Dockview layout on purpose (never in toJSON). */
const COLLAPSED_KEY = "litecode-shell-rail-v1";
const WIDTH_KEY = "litecode-shell-rail-width-v1";
const DEFAULT_WIDTH = 260;
const MIN_WIDTH = 180;
const MAX_WIDTH = 520;

function clampWidth(width: number): number {
  const viewportCap =
    typeof window !== "undefined" && window.innerWidth > 0
      ? Math.max(MIN_WIDTH, Math.floor(window.innerWidth * 0.5))
      : MAX_WIDTH;
  const max = Math.min(MAX_WIDTH, viewportCap);
  return Math.min(max, Math.max(MIN_WIDTH, Math.round(width)));
}

function readExpanded(): boolean {
  try {
    return window.localStorage.getItem(COLLAPSED_KEY) !== "1";
  } catch {
    return true;
  }
}

function readWidth(): number {
  try {
    const raw = Number(window.localStorage.getItem(WIDTH_KEY));
    if (!Number.isFinite(raw) || raw <= 0) return DEFAULT_WIDTH;
    return clampWidth(raw);
  } catch {
    return DEFAULT_WIDTH;
  }
}

function toneClass(asking: number): string {
  return asking > 0 ? "bg-(--_dk-amber-500)" : "bg-(--_dk-accent-hover)";
}

/**
 * Fixed, non-draggable left rail: never a Dockview panel, never a drop target.
 * Shares the Dockview edge-group visual language (`--_dk-side` strip, 34px tab,
 * `--_dk-sidepanel` drawer, `--_dk-line` hairline sash).
 */
export function ShellRail() {
  const [expanded, setExpanded] = useState<boolean>(readExpanded);
  const [drawerWidth, setDrawerWidth] = useState<number>(readWidth);
  const drawerWidthRef = useRef(drawerWidth);
  drawerWidthRef.current = drawerWidth;
  const [dragging, setDragging] = useState(false);
  const draggingRef = useRef(false);
  const dragStartRef = useRef({ x: 0, width: drawerWidth });

  const byWorkspace = useWorkspaceBadgesStore((s) => s.byWorkspace);
  const unread = useUnreadStore((s) => s.unread);

  const totals = useMemo(() => {
    let running = 0;
    let asking = 0;
    for (const badge of Object.values(byWorkspace)) {
      running += badge.running.length;
      asking += badge.asking.length;
    }
    return { running, asking, unread: Object.keys(unread).length };
  }, [byWorkspace, unread]);

  useEffect(() => {
    try {
      window.localStorage.setItem(COLLAPSED_KEY, expanded ? "0" : "1");
    } catch {
      // private mode: the drawer still toggles for this session
    }
  }, [expanded]);

  const onResizeStart = (e: ReactPointerEvent) => {
    e.preventDefault();
    draggingRef.current = true;
    setDragging(true);
    dragStartRef.current = { x: e.clientX, width: drawerWidthRef.current };
    (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    document.body.style.userSelect = "none";
    document.body.style.cursor = "ew-resize";
  };

  const onResizeMove = (e: ReactPointerEvent) => {
    if (!draggingRef.current) return;
    const pulled = e.clientX - dragStartRef.current.x;
    setDrawerWidth(clampWidth(dragStartRef.current.width + pulled));
  };

  const onResizeEnd = (e: ReactPointerEvent) => {
    if (!draggingRef.current) return;
    draggingRef.current = false;
    setDragging(false);
    const el = e.currentTarget as HTMLElement;
    if (el.hasPointerCapture?.(e.pointerId)) {
      el.releasePointerCapture?.(e.pointerId);
    }
    document.body.style.userSelect = "";
    document.body.style.cursor = "";
    try {
      window.localStorage.setItem(WIDTH_KEY, String(drawerWidthRef.current));
    } catch {
      // private mode
    }
  };

  const Icon = getPanelIcon("sessions");
  const glow = expanded ? "0 0 8px rgba(41, 151, 255, 0.15)" : "none";
  const count = totals.unread + totals.running;
  const label = i18n.t("session.sectionTitle");
  const tip =
    count > 0 ? `${label} · ${count}${totals.asking > 0 ? " !" : ""}` : label;

  return (
    <div
      data-shell-rail=""
      className={`flex h-full flex-shrink-0 select-none items-stretch bg-(--_dk-side) ${
        expanded ? "" : "border-r border-(--_dk-line)"
      }`}
    >
      <div className="flex w-[34px] shrink-0 flex-col items-center bg-(--_dk-side)">
        <button
          type="button"
          onClick={() => setExpanded((open) => !open)}
          aria-expanded={expanded}
          aria-label={label}
          title={tip}
          className={`flex h-[34px] w-full items-center justify-center transition-colors duration-120 hover:brightness-125 active:brightness-75 ${
            expanded
              ? "bg-(--_dk-sidepanel) text-(--_dk-text-primary)"
              : "bg-(--_dk-side) text-(--_dk-text-muted)"
          }`}
        >
          <span className="relative inline-flex items-center justify-center">
            <span className="transition-all duration-120" style={{ filter: glow }}>
              <Icon size={16} weight={expanded ? ("fill" as "regular") : "regular"} />
            </span>
            {count > 0 && (
              <span
                aria-hidden
                className={`absolute -top-1.5 -right-2 rounded-full px-1 text-[9px] leading-3 font-medium text-white ${toneClass(totals.asking)}`}
              >
                {count > 99 ? "99+" : count}
              </span>
            )}
          </span>
        </button>
      </div>
      {expanded && (
        <>
          <div
            data-testid="shell-rail-drawer"
            data-overlay-boundary=""
            className="h-full shrink-0 overflow-hidden bg-(--_dk-sidepanel)"
            style={{ width: drawerWidth }}
          >
            <WorkspaceList />
          </div>
          <div
            role="separator"
            aria-orientation="vertical"
            aria-label="Resize sessions sidebar"
            data-testid="shell-rail-resize"
            onPointerDown={onResizeStart}
            onPointerMove={onResizeMove}
            onPointerUp={onResizeEnd}
            onPointerCancel={onResizeEnd}
            className={`relative w-1 shrink-0 cursor-ew-resize transition-colors duration-120 after:pointer-events-none after:absolute after:inset-y-0 after:left-1/2 after:w-px after:-translate-x-1/2 after:bg-(--_dk-line) after:content-[''] ${
              dragging
                ? "bg-(--_dk-accent)"
                : "bg-transparent hover:bg-(--_dk-line-visible)"
            }`}
          />
        </>
      )}
    </div>
  );
}
