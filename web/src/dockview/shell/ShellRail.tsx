import { useEffect, useMemo, useState } from "react";

import { WorkspaceList } from "../../components/WorkspaceList";
import i18n from "../../i18n";
import { useUnreadStore } from "../../stores/unreadStore";
import { useWorkspaceBadgesStore } from "../../stores/workspaceBadges";
import { getPanelIcon } from "../tabs/icons";

/** Drawer state lives outside Dockview layout on purpose (never in toJSON). */
const COLLAPSED_KEY = "litecode-shell-rail-v1";

function readExpanded(): boolean {
  try {
    return window.localStorage.getItem(COLLAPSED_KEY) !== "1";
  } catch {
    return true;
  }
}

function toneClass(asking: number): string {
  return asking > 0 ? "bg-(--_dk-amber-500)" : "bg-(--_dk-accent-hover)";
}

/**
 * Fixed, non-draggable left rail: never a Dockview panel, never a drop target.
 * The toggle keeps EdgeTab's visual language so the rail reads as one surface.
 */
export function ShellRail() {
  const [expanded, setExpanded] = useState<boolean>(readExpanded);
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

  const Icon = getPanelIcon("sessions");
  const glow = expanded ? "0 0 8px rgba(41, 151, 255, 0.15)" : "none";
  const count = totals.unread + totals.running;
  const label = i18n.t("session.sectionTitle");
  const tip =
    count > 0 ? `${label} · ${count}${totals.asking > 0 ? " !" : ""}` : label;

  return (
    <div
      data-shell-rail=""
      className="flex h-full flex-shrink-0 select-none items-stretch border-r border-(--_dk-line-visible) bg-(--_dk-overlay)"
    >
      <div className="flex w-9 shrink-0 flex-col items-center border-r border-(--_dk-line) py-1">
        <button
          type="button"
          onClick={() => setExpanded((open) => !open)}
          aria-expanded={expanded}
          aria-label={label}
          title={tip}
          className="flex h-9 w-full items-center justify-center transition-colors duration-120 hover:brightness-125 active:brightness-75"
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
        <div className="h-full w-[260px] min-w-[260px] overflow-hidden">
          <WorkspaceList />
        </div>
      )}
    </div>
  );
}
