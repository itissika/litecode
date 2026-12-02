import { beforeEach, describe, expect, it, vi } from "vitest";
import { act, renderHook } from "@testing-library/react";

import type { SessionInfo } from "../api/types";
import type { WorkspaceListEntry } from "../api/workspaces";
import { useSettingsPersist } from "../lib/settingsPersist";
import { useSessionStore } from "./sessionStore";
import { isTurnBusy } from "./turnActivity";
import { EMPTY_SLICE, useTurnStore } from "./turnStore";
import { useWorkspaceStore } from "./workspaceStore";

function ws(id: string, overrides: Partial<WorkspaceListEntry> = {}): WorkspaceListEntry {
  return {
    workspace_id: id,
    root: `/repo/${id}`,
    display_name: id,
    mounted: true,
    is_default: id === "ws-a",
    last_opened_at: 0,
    pinned: false,
    sort_index: 0,
    active_turns: false,
    ...overrides,
  };
}

function sess(id: string, running: boolean, status?: SessionInfo["status"]): SessionInfo {
  return {
    id,
    project: "/repo",
    updated_at: 1,
    preview: "",
    title: null,
    folder_id: null,
    label: "",
    running,
    status: status ?? (running ? "running" : "idle"),
    turn: null,
    agent_id: "default",
    model_id: null,
    api_model_id: "",
  } as SessionInfo;
}

beforeEach(() => {
  useSessionStore.setState({ byWorkspace: {} });
  useTurnStore.setState({ byId: new Map() });
  useWorkspaceStore.setState({
    workspaces: [ws("ws-a"), ws("ws-b")],
    activeWorkspaceId: "ws-a",
    booted: true,
  } as never);
});

describe("turnActivity — single source of truth from sessionStore", () => {
  it("derives per-workspace and global busy state from sessionStore and ignores stale active_turns", () => {
    useWorkspaceStore.setState({
      workspaces: [ws("ws-a", { active_turns: true }), ws("ws-b")],
      activeWorkspaceId: "ws-a",
    } as never);
    useSessionStore.setState({
      byWorkspace: {
        "ws-a": { sessions: [sess("s-a", false, "idle")], folders: [] },
        "ws-b": { sessions: [sess("s-b", true, "running")], folders: [] },
      },
    });

    // Stale active_turns on ws-a must not lock ws-a once its sessions are idle.
    expect(isTurnBusy("ws-a")).toBe(false);
    // Background workspace ws-b running locks ws-b AND global.
    expect(isTurnBusy("ws-b")).toBe(true);
    expect(isTurnBusy()).toBe(true);
  });

  it("clears immediately when a turn finishes and never reports unmounted workspaces as busy", () => {
    useWorkspaceStore.setState({
      workspaces: [ws("ws-a"), ws("ws-b", { mounted: false })],
      activeWorkspaceId: "ws-a",
    } as never);
    useSessionStore.setState({
      byWorkspace: {
        "ws-b": { sessions: [sess("s-b", true, "running")], folders: [] },
      },
    });
    expect(isTurnBusy("ws-b")).toBe(false);
    expect(isTurnBusy()).toBe(false);
  });

  it("attributes optimistic turnStore busy slices strictly to their owning workspace", () => {
    useSessionStore.setState({
      byWorkspace: {
        "ws-a": { sessions: [sess("s-a", false, "idle")], folders: [] },
        "ws-b": { sessions: [sess("s-b", false, "idle")], folders: [] },
      },
    });
    useTurnStore.setState({
      byId: new Map([["s-b", { ...EMPTY_SLICE, runState: "running" }]]),
    });

    expect(isTurnBusy("ws-b")).toBe(true);
    expect(isTurnBusy("ws-a")).toBe(false);
    expect(isTurnBusy()).toBe(true);
  });

  it("gates useSettingsPersist on the scoped workspaceId without blocking sibling workspaces", async () => {
    vi.useFakeTimers();
    try {
      const commitA = vi.fn(async () => {});
      const commitB = vi.fn(async () => {});
      useSessionStore.setState({
        byWorkspace: {
          "ws-a": { sessions: [sess("s-a", false, "idle")], folders: [] },
          "ws-b": { sessions: [sess("s-b", true, "running")], folders: [] },
        },
      });

      const hookA = renderHook(
        ({ d }: { d: string }) =>
          useSettingsPersist(d, {
            workspaceId: "ws-a",
            debounceMs: 50,
            serialize: (v) => ({ ok: v }),
            commit: commitA,
            revert: () => {},
            setStatus: () => {},
          }),
        { initialProps: { d: "v1" } },
      );
      const hookB = renderHook(
        ({ d }: { d: string }) =>
          useSettingsPersist(d, {
            workspaceId: "ws-b",
            debounceMs: 50,
            serialize: (v) => ({ ok: v }),
            commit: commitB,
            revert: () => {},
            setStatus: () => {},
          }),
        { initialProps: { d: "v1" } },
      );

      // Edit both while ws-b is busy (via sessionStore alone, turnStore empty).
      hookA.rerender({ d: "v2" });
      hookB.rerender({ d: "v2" });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(100);
      });

      // ws-a commits immediately; ws-b is held cleanly (no doomed PUT).
      expect(commitA).toHaveBeenCalledTimes(1);
      expect(commitB).toHaveBeenCalledTimes(0);

      // Once ws-b finishes, its held draft commits once.
      await act(async () => {
        useSessionStore.setState({
          byWorkspace: {
            "ws-a": { sessions: [sess("s-a", false, "idle")], folders: [] },
            "ws-b": { sessions: [sess("s-b", false, "idle")], folders: [] },
          },
        });
      });
      await act(async () => {
        await vi.advanceTimersByTimeAsync(100);
      });
      expect(commitB).toHaveBeenCalledTimes(1);

      hookA.unmount();
      hookB.unmount();
    } finally {
      vi.useRealTimers();
    }
  });
});
