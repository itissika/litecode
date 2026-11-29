import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from "react";

import { WorkspaceList } from "../../components/WorkspaceList";
import { activeDockviewWorkspace, dockviewOf } from "../workbench/host";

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

/**
 * Synchronously relayout the active workspace's Dockview in the same frame
 * after mutating the rail drawer width so the left rail and right stage never
 * tear by one ResizeObserver frame.
 */
function syncActiveDockviewLayout(): void {
  const wsId = activeDockviewWorkspace();
  if (!wsId) return;
  const api = dockviewOf(wsId);
  if (!api) return;
  const host = document.querySelector<HTMLElement>(
    `[data-workspace="${CSS.escape(wsId)}"]`,
  );
  if (!host || host.clientWidth <= 0 || host.clientHeight <= 0) return;
  api.layout(host.clientWidth, host.clientHeight);
}

/**
 * Fixed, non-draggable left rail: never a Dockview panel, never a drop target.
 * Collapsed it is the 34px `--_dk-side` strip; expanded it is the
 * `--_dk-sidepanel` drawer with the split-view 1px `--_dk-line` separator and
 * a 4px sash overlaid on the drawer edge: transparent at rest, washed in on
 * hover / drag.
 */
export function ShellRail() {
  const [expanded, setExpanded] = useState<boolean>(readExpanded);
  const [drawerWidth, setDrawerWidth] = useState<number>(readWidth);
  const drawerRef = useRef<HTMLDivElement>(null);
  const drawerWidthRef = useRef(drawerWidth);
  drawerWidthRef.current = drawerWidth;
  const [dragging, setDragging] = useState(false);
  const draggingRef = useRef(false);
  const dragStartRef = useRef({ x: 0, width: drawerWidth });

  useEffect(() => {
    try {
      window.localStorage.setItem(COLLAPSED_KEY, expanded ? "0" : "1");
    } catch {
      // private mode: the drawer still toggles for this session
    }
  }, [expanded]);

  const toggleExpanded = useCallback(() => {
    setExpanded((open) => !open);
  }, []);

  const onResizeStart = (e: ReactPointerEvent) => {
    e.preventDefault();
    draggingRef.current = true;
    setDragging(true);
    if (drawerRef.current) drawerRef.current.style.transition = "none";
    dragStartRef.current = { x: e.clientX, width: drawerWidthRef.current };
    (e.currentTarget as HTMLElement).setPointerCapture?.(e.pointerId);
    document.body.style.userSelect = "none";
    document.body.style.cursor = "ew-resize";
  };

  const onResizeMove = (e: ReactPointerEvent) => {
    if (!draggingRef.current) return;
    const pulled = e.clientX - dragStartRef.current.x;
    const next = clampWidth(dragStartRef.current.width + pulled);
    if (next === drawerWidthRef.current) return;
    drawerWidthRef.current = next;
    // Direct DOM width write avoids per-pixel React re-renders of WorkspaceList
    // and keeps the active Dockview layout synchronized in the same frame.
    if (drawerRef.current) {
      drawerRef.current.style.width = `${next}px`;
    }
    syncActiveDockviewLayout();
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
    const committed = drawerWidthRef.current;
    if (drawerRef.current) {
      drawerRef.current.style.width = `${committed}px`;
      drawerRef.current.style.transition = "";
    }
    setDrawerWidth(committed);
    try {
      window.localStorage.setItem(WIDTH_KEY, String(committed));
    } catch {
      // private mode
    }
  };

  return (
    <div
      data-shell-rail=""
      data-expanded={expanded ? "true" : "false"}
      className={`relative flex h-full flex-shrink-0 select-none items-stretch bg-(--_dk-side) ${
        expanded ? "" : "border-r border-(--_dk-line)"
      }`}
    >
      <div
        ref={drawerRef}
        data-testid="shell-rail-drawer"
        data-overlay-boundary=""
        data-collapsed={expanded ? undefined : "true"}
        className={`h-full shrink-0 overflow-hidden ${
          expanded ? "bg-(--_dk-sidepanel)" : "bg-(--_dk-side)"
        }`}
        style={{
          width: expanded ? drawerWidth : 34,
          transition: dragging
            ? "none"
            : "width 200ms ease-out, background-color 200ms ease-out",
        }}
      >
        <WorkspaceList collapsed={!expanded} onToggle={toggleExpanded} />
      </div>
      {expanded && (
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="Resize sessions sidebar"
          data-testid="shell-rail-resize"
          onPointerDown={onResizeStart}
          onPointerMove={onResizeMove}
          onPointerUp={onResizeEnd}
          onPointerCancel={onResizeEnd}
          className={`absolute inset-y-0 right-0 z-10 w-1 cursor-ew-resize transition-colors duration-120 after:pointer-events-none after:absolute after:inset-y-0 after:right-0 after:w-px after:bg-(--_dk-line) after:content-[''] ${
            dragging
              ? "bg-(--_dk-line-visible)"
              : "bg-transparent hover:bg-(--_dk-line-visible)"
          }`}
        />
      )}
    </div>
  );
}
