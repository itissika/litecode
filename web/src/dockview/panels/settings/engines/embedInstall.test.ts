import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ComponentProgressEvent } from "../../../../api/auth";
import type { EnginesDetail } from "../../../../api/workspace";
import * as workspace from "../../../../api/workspace";
import {
  ENGINES_CHANGED_EVENT,
  installEmbedInstallWatcher,
  restartRetrievalAfterEmbedInstall,
} from "./embedInstall";
import type { EngineUsable } from "./retrievalBar";
import { stubDesktopBridge } from "../../../../test/desktopBridge";
import { useWorkspaceStore } from "../../../../stores/workspaceStore";

const getEnginesDetail = vi.spyOn(workspace, "getEnginesDetail");
const refreshRetrieval = vi.spyOn(workspace, "refreshRetrieval");

function detail(usable: EngineUsable): EnginesDetail {
  const ready = { state: "ready" as const, phase: null, chunks_done: 0, chunks_total: 0, chunks_pending: 0, files_pending: 0, error: null };
  const retrieval =
    usable === "stopped"
      ? { enabled: false, global_enabled: true, model_ready: true, available: false, state: "stopped", worker_alive: false, total: ready, code: ready }
      : usable === "warming"
        ? { enabled: true, global_enabled: true, model_ready: true, available: false, state: "warming", worker_alive: false, total: ready, code: ready }
        : usable === "unavailable"
          ? { enabled: true, global_enabled: true, model_ready: false, available: false, state: "failed", worker_alive: false, total: ready, code: ready }
          : { enabled: true, global_enabled: true, model_ready: true, available: true, state: "warm", worker_alive: true, total: ready, code: ready };
  return {
    retrieval,
    lsp: { enabled: false, auto_install: false, active: false, pids: [], installs: {} },
  };
}

let changed = 0;
const onChanged = () => {
  changed += 1;
};

beforeEach(() => {
  changed = 0;
  getEnginesDetail.mockReset();
  refreshRetrieval.mockReset().mockResolvedValue({ desired: true, mode: "full" } as never);
  // Isolated unit tests run with an empty roster: the single unscoped call.
  useWorkspaceStore.setState({ workspaces: [], activeWorkspaceId: null } as never);
  window.addEventListener(ENGINES_CHANGED_EVENT, onChanged);
});

afterEach(() => {
  window.removeEventListener(ENGINES_CHANGED_EVENT, onChanged);
  delete window.litecode;
});

describe("restartRetrievalAfterEmbedInstall", () => {
  it("restarts a retrieval engine that failed for lack of the model, then notifies views", async () => {
    getEnginesDetail.mockResolvedValue(detail("unavailable"));
    await restartRetrievalAfterEmbedInstall();
    expect(refreshRetrieval).toHaveBeenCalledTimes(1);
    expect(changed).toBe(1);
  });

  it.each(["stopped", "ready"] as const)("leaves a %s engine alone but still notifies", async (usable) => {
    getEnginesDetail.mockResolvedValue(detail(usable));
    await restartRetrievalAfterEmbedInstall();
    expect(refreshRetrieval).not.toHaveBeenCalled();
    expect(changed).toBe(1);
  });

  it("waits out a warmup that started before the model landed", async () => {
    getEnginesDetail
      .mockResolvedValueOnce(detail("warming"))
      .mockResolvedValueOnce(detail("warming"))
      .mockResolvedValue(detail("unavailable"));
    await restartRetrievalAfterEmbedInstall({ pollMs: 1 });
    expect(getEnginesDetail).toHaveBeenCalledTimes(3);
    expect(refreshRetrieval).toHaveBeenCalledTimes(1);
  });

  it("dedupes overlapping calls (card + app watcher) and survives server errors", async () => {
    getEnginesDetail.mockResolvedValue(detail("unavailable"));
    refreshRetrieval.mockRejectedValueOnce(new Error("engine not desired"));
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    await Promise.all([restartRetrievalAfterEmbedInstall(), restartRetrievalAfterEmbedInstall()]);
    expect(refreshRetrieval).toHaveBeenCalledTimes(1);
    expect(changed).toBe(1);
    warn.mockRestore();
  });
});

describe("retrieval restart fan-out (P2-3)", () => {
  function wsRow(
    workspaceId: string,
    mounted: boolean,
  ): ReturnType<typeof useWorkspaceStore.getState>["workspaces"][number] {
    return {
      workspace_id: workspaceId,
      root: `C:\\ws\\${workspaceId}`,
      display_name: workspaceId,
      last_opened_at: 1,
      pinned: false,
      sort_index: 0,
      mounted,
      is_default: false,
      active_turns: false,
    };
  }

  it("reconciles every mounted workspace by explicit id", async () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", true), wsRow("ws-b", true), wsRow("ws-c", false)],
      activeWorkspaceId: "ws-a",
    } as never);
    getEnginesDetail.mockResolvedValue(detail("unavailable"));

    await restartRetrievalAfterEmbedInstall();

    // Unmounted rows are skipped; no ambient/undefined call is made.
    expect(getEnginesDetail.mock.calls).toEqual([["ws-a"], ["ws-b"]]);
    expect(refreshRetrieval.mock.calls).toEqual([["ws-a"], ["ws-b"]]);
    expect(changed).toBe(1);
  });

  it("never lands on the ambient workspace when the user switches mid-settle", async () => {
    useWorkspaceStore.setState({
      workspaces: [wsRow("ws-a", true)],
      activeWorkspaceId: "ws-a",
    } as never);
    getEnginesDetail
      .mockResolvedValueOnce(detail("warming"))
      .mockResolvedValue(detail("unavailable"));

    const flight = restartRetrievalAfterEmbedInstall({ pollMs: 1 });
    // The user switches while the warmup settles.
    useWorkspaceStore.setState({ activeWorkspaceId: "ws-other" } as never);
    await flight;

    for (const [id] of getEnginesDetail.mock.calls) expect(id).toBe("ws-a");
    for (const [id] of refreshRetrieval.mock.calls) expect(id).toBe("ws-a");
  });

  it("falls back to the routed call when the roster is empty", async () => {
    getEnginesDetail.mockResolvedValue(detail("unavailable"));
    await restartRetrievalAfterEmbedInstall();
    expect(getEnginesDetail.mock.calls).toEqual([[undefined]]);
    expect(refreshRetrieval.mock.calls).toEqual([[undefined]]);
  });
});

describe("installEmbedInstallWatcher", () => {  function bridge(mode: "local" | "remote") {
    let handler: ((event: ComponentProgressEvent) => void) | null = null;
    window.litecode = stubDesktopBridge({
      getSessionMode: () => mode,
      onComponentProgress: (h) => {
        handler = h;
        return () => {
          handler = null;
        };
      },
    });
    return { emit: (event: ComponentProgressEvent) => handler?.(event), attached: () => handler !== null };
  }

  it("restarts retrieval on embed-model done only", async () => {
    getEnginesDetail.mockResolvedValue(detail("unavailable"));
    const host = bridge("local");
    const stop = installEmbedInstallWatcher();
    host.emit({ id: "embed-model", phase: "downloading", percent: 0, message: "…" });
    host.emit({ id: "linux-server", phase: "done", percent: 0, message: "ready" });
    expect(getEnginesDetail).not.toHaveBeenCalled();
    host.emit({ id: "embed-model", phase: "done", percent: 0, message: "ready" });
    await vi.waitFor(() => expect(refreshRetrieval).toHaveBeenCalledTimes(1));
    stop();
    expect(host.attached()).toBe(false);
  });

  it("does nothing in remote sessions or without the desktop bridge", () => {
    expect(() => installEmbedInstallWatcher()()).not.toThrow();
    const host = bridge("remote");
    installEmbedInstallWatcher();
    expect(host.attached()).toBe(false);
  });
});
