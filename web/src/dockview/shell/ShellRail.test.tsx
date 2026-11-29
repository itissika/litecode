import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../components/WorkspaceList", () => ({
  WorkspaceList: ({
    collapsed = false,
    onToggle,
  }: {
    collapsed?: boolean;
    onToggle?: () => void;
  }) => (
    <div
      data-testid="workspace-list"
      data-collapsed={collapsed ? "true" : "false"}
    >
      <button type="button" aria-expanded={!collapsed} onClick={onToggle} />
    </div>
  ),
}));

import { useUnreadStore } from "../../stores/unreadStore";
import { useWorkspaceBadgesStore } from "../../stores/workspaceBadges";
import { ShellRail } from "./ShellRail";

const KEY = "litecode-shell-rail-v1";

function rail(): HTMLElement {
  const element = document.querySelector("[data-shell-rail]");
  if (!element) throw new Error("shell rail missing");
  return element as HTMLElement;
}

function toggle(): HTMLElement {
  return rail().querySelector("button") as HTMLElement;
}

function drawer(): Element | null {
  return document.querySelector("[data-testid='workspace-list']");
}

function drawerShell(): HTMLElement {
  const element = document.querySelector("[data-testid='shell-rail-drawer']");
  if (!element) throw new Error("shell rail drawer missing");
  return element as HTMLElement;
}

beforeEach(() => {
  window.localStorage.clear();
  useUnreadStore.setState({ unread: {}, wsBySession: {} });
  useWorkspaceBadgesStore.setState({ byWorkspace: {} });
});

afterEach(() => {
  cleanup();
});

describe("ShellRail shell contract", () => {
  it("renders outside Dockview as a non-draggable rail", () => {
    render(<ShellRail />);
    expect(rail()).toBeTruthy();
    expect(rail().getAttribute("draggable")).toBeNull();
    expect(rail().querySelector("[draggable='true']")).toBeNull();
    expect(rail().closest(".dv-dockview")).toBeNull();
  });

  it("starts expanded when nothing is persisted", () => {
    render(<ShellRail />);
    expect(drawer()).toBeTruthy();
    expect(drawer()?.getAttribute("data-collapsed")).toBe("false");
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
  });

  it("renders no activity count badge on the rail tab", () => {
    useWorkspaceBadgesStore.setState({
      byWorkspace: {
        ws: { running: ["s-1"], asking: [], updatedAt: 1 },
      },
    });
    useUnreadStore.setState({
      unread: { "s-2": true },
      wsBySession: { "s-2": "ws" },
    });

    render(<ShellRail />);
    expect(toggle().textContent).toBe("");
  });
});

describe("ShellRail drawer toggle", () => {
  it("collapses and persists the closed state", () => {
    render(<ShellRail />);
    fireEvent.click(toggle());
    expect(drawer()?.getAttribute("data-collapsed")).toBe("true");
    expect(drawerShell().style.width).toBe("34px");
    expect(drawerShell().style.transition).toContain("width 200ms");
    expect(drawerShell().style.transition).toContain("background-color 200ms");
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    expect(window.localStorage.getItem(KEY)).toBe("1");
  });

  it("expands again and persists the open state", () => {
    render(<ShellRail />);
    fireEvent.click(toggle());
    fireEvent.click(toggle());
    expect(drawer()).toBeTruthy();
    expect(window.localStorage.getItem(KEY)).toBe("0");
  });

  it("honours a persisted collapsed rail on mount", () => {
    window.localStorage.setItem(KEY, "1");
    render(<ShellRail />);
    expect(drawer()?.getAttribute("data-collapsed")).toBe("true");
    expect(drawerShell().style.width).toBe("34px");
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
  });
});

describe("ShellRail resize", () => {
  it("resizes the drawer by dragging the seam, clamps bounds, and persists width", () => {
    render(<ShellRail />);
    const drawerEl = document.querySelector("[data-testid='shell-rail-drawer']") as HTMLElement;
    const handle = document.querySelector("[data-testid='shell-rail-resize']") as HTMLElement;
    expect(drawerEl.style.width).toBe("260px");
    expect(handle.className).toContain("absolute");
    expect(handle.className).toContain("right-0");
    expect(handle.className).toContain("bg-transparent");

    fireEvent.pointerDown(handle, { pointerId: 1, clientX: 260 });
    expect(drawerEl.style.transition).toBe("none");
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 340 });
    expect(drawerEl.style.width).toBe("340px");

    // Clamp lower bound.
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 0 });
    expect(drawerEl.style.width).toBe("180px");

    // Clamp upper bound and persist.
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 900 });
    expect(drawerEl.style.width).toBe("512px");
    fireEvent.pointerUp(handle, { pointerId: 1, clientX: 900 });
    expect(drawerEl.style.transition).toContain("width 200ms");
    expect(drawerEl.style.transition).toContain("background-color 200ms");
    expect(window.localStorage.getItem("litecode-shell-rail-width-v1")).toBe("512");

    cleanup();
    render(<ShellRail />);
    const restored = document.querySelector("[data-testid='shell-rail-drawer']") as HTMLElement;
    expect(restored.style.width).toBe("512px");
  });
});
