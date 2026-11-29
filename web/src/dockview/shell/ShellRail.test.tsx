import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../../components/WorkspaceList", () => ({
  WorkspaceList: () => <div data-testid="workspace-list" />,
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
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
  });
});

describe("ShellRail drawer toggle", () => {
  it("collapses and persists the closed state", () => {
    render(<ShellRail />);
    fireEvent.click(toggle());
    expect(drawer()).toBeNull();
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
    expect(drawer()).toBeNull();
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
  });
});
