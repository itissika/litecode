import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("dockview-react", () => ({
  DockviewReact: ({ className }: { className?: string }) => (
    <div data-testid="mock-dockview" className={className} />
  ),
}));

vi.mock("../hooks/useDockviewConfig", () => ({
  useDockviewConfig: () => ({
    apiRef: { current: null },
    onReady: vi.fn(),
    onWillDrop: vi.fn(),
    getTabContextMenuItems: vi.fn(() => []),
  }),
}));

vi.mock("../workbench/lifecycle", () => ({
  stopWorkbench: vi.fn(),
}));

vi.mock("../workbench/windows", () => ({
  onPopoutCountChange: () => () => {},
}));

import { useWorkbenchTierStore } from "../../stores/workbenchTierStore";
import { useWorkspaceStore } from "../../stores/workspaceStore";
import { WorkspaceStage } from "./WorkspaceStage";

beforeEach(() => {
  useWorkbenchTierStore.setState({
    activeId: null,
    lruOrder: [],
    maxKeepAlive: 3,
    popoutCounts: {},
    ptyCounts: {},
    liveIds: [],
    tiers: {},
  });
  useWorkspaceStore.setState({
    workspaces: [],
    activeWorkspaceId: "ws-a",
    booted: true,
    loading: false,
    error: null,
  });
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("WorkspaceStage DOM stability on workspace switch", () => {
  it("does not reorder mounted workspace host DOM nodes when switching A -> B -> A", () => {
    const { container } = render(<WorkspaceStage theme={{} as never} />);

    // Switch A -> B so both workspaces are mounted (tier 0 + tier 1).
    act(() => {
      useWorkspaceStore.setState({ activeWorkspaceId: "ws-b" });
    });

    const stage = container.firstElementChild as HTMLElement;
    const hostA = stage.querySelector<HTMLElement>('[data-workspace="ws-a"]');
    const hostB = stage.querySelector<HTMLElement>('[data-workspace="ws-b"]');
    expect(hostA).toBeTruthy();
    expect(hostB).toBeTruthy();

    const orderBefore = Array.from(stage.children).map((el) =>
      el.getAttribute("data-workspace"),
    );
    const insertBeforeSpy = vi.spyOn(stage, "insertBefore");

    // Switch back B -> A: must only flip visibility, never call insertBefore
    // (which silently resets scrollTop = 0 in browsers without firing scroll).
    act(() => {
      useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    });

    const orderAfter = Array.from(stage.children).map((el) =>
      el.getAttribute("data-workspace"),
    );
    expect(orderAfter).toEqual(orderBefore);
    expect(insertBeforeSpy).not.toHaveBeenCalled();
  });
});
