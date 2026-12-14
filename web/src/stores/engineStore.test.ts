import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  catalogPollDelayMs,
  getEngineBucket,
  resetCatalogPollState,
  setEngineDetailPolling,
  useEngineStore,
} from "./engineStore";
import { useWorkspaceStore } from "./workspaceStore";
import { useToastStore } from "./toastStore";
import type { EnginesDetail } from "../api/workspace";
import type { EngineWarmupState } from "../api/settings";

vi.mock("../api/workspace", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../api/workspace")>();
  return {
    ...actual,
    getEnginesDetail: vi.fn(),
  };
});

import { getEnginesDetail } from "../api/workspace";

const mockedGetEnginesDetail = vi.mocked(getEnginesDetail);

function enginesDetail(state: EngineWarmupState): EnginesDetail {
  const ready = { state: "ready" as const, phase: null, chunks_done: 0, chunks_total: 0, chunks_pending: 0, files_pending: 0, error: null };
  return {
    retrieval: {
      enabled: state !== "stopped",
      global_enabled: true,
      model_ready: state !== "failed",
      available: state === "warm",
      state,
      error: null,
      worker_alive: state === "warm",
      total: ready,
      code: ready,
    },
    lsp: {
      enabled: true,
      auto_install: false,
      active: state === "warm",
      pids: [],
      installs: {},
    },
  };
}

beforeEach(() => {
  resetCatalogPollState();
  useEngineStore.setState({ byWorkspace: {} });
  useWorkspaceStore.setState({ activeWorkspaceId: null });
  useToastStore.setState({ toasts: [] });
  mockedGetEnginesDetail.mockReset();
});

afterEach(() => {
  resetCatalogPollState();
  vi.useRealTimers();
});

describe("catalogPollDelayMs (FE-03 backoff sequence)", () => {
  it("grows exponentially from the base and caps at the maximum", () => {
    const sequence = [1, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(catalogPollDelayMs);
    expect(sequence).toEqual([
      500, 1000, 2000, 4000, 8000, 8000, 8000, 8000, 8000, 8000,
    ]);
  });
});

describe("ensureLoaded polls the workspace detail route", () => {
  it("keeps polling with backoff while an engine warms, then settles", async () => {
    vi.useFakeTimers();
    mockedGetEnginesDetail
      .mockResolvedValueOnce(enginesDetail("warming"))
      .mockResolvedValueOnce(enginesDetail("warming"))
      .mockResolvedValueOnce(enginesDetail("warm"));

    void useEngineStore.getState().ensureLoaded("ws-a");
    await vi.advanceTimersByTimeAsync(500);
    await vi.advanceTimersByTimeAsync(1000);

    expect(mockedGetEnginesDetail).toHaveBeenCalledTimes(3);
    expect(mockedGetEnginesDetail).toHaveBeenCalledWith("ws-a");
    expect(useEngineStore.getState().byWorkspace["ws-a"].engineStatuses.lsp.state).toBe("warm");
  });

  it("keeps polling quietly after the cap while an engine stays warming — no error toast", async () => {
    vi.useFakeTimers();
    mockedGetEnginesDetail.mockResolvedValue(enginesDetail("warming"));

    void useEngineStore.getState().ensureLoaded("ws-a");
    const delays = [500, 1000, 2000, 4000, 8000, 8000, 8000, 8000];
    for (const delay of delays) {
      await vi.advanceTimersByTimeAsync(delay);
    }

    expect(mockedGetEnginesDetail).toHaveBeenCalledTimes(9);
    expect(useToastStore.getState().toasts).toHaveLength(0);
  });

  it("toasts a sustained fetch error once, then retries without repeating the toast", async () => {
    vi.useFakeTimers();
    mockedGetEnginesDetail.mockRejectedValue(new Error("catalog fetch failed"));
    const shown: string[] = [];
    let toastCount = 0;
    const unsub = useToastStore.subscribe((s) => {
      if (s.toasts.length > toastCount) {
        shown.push(s.toasts[s.toasts.length - 1].message);
      }
      toastCount = s.toasts.length;
    });

    void useEngineStore.getState().ensureLoaded("ws-a");
    const delays = [500, 1000, 2000, 4000, 8000, 8000, 8000, 8000];
    for (const delay of delays) {
      await vi.advanceTimersByTimeAsync(delay);
    }

    expect(shown).toEqual(["catalog fetch failed"]);
    unsub();
  });

  it("applies detail without fetching it itself", () => {
    useEngineStore.getState().applyFromDetail(enginesDetail("warm"), "ws-a");
    expect(mockedGetEnginesDetail).not.toHaveBeenCalled();
    expect(useEngineStore.getState().byWorkspace["ws-a"].engineStatuses.lsp.state).toBe("warm");
  });

  it("does not poll while the Engines page is detail-polling", async () => {
    vi.useFakeTimers();
    setEngineDetailPolling(true);
    mockedGetEnginesDetail.mockResolvedValue(enginesDetail("warming"));
    void useEngineStore.getState().ensureLoaded("ws-a");
    await vi.advanceTimersByTimeAsync(8000);
    expect(mockedGetEnginesDetail).toHaveBeenCalledTimes(1);
    setEngineDetailPolling(false);
  });
});

describe("engineStore workspace bucketing", () => {
  it("keeps a warming engine in its own bucket and isolates siblings", async () => {
    mockedGetEnginesDetail.mockResolvedValue(enginesDetail("warming"));

    await useEngineStore.getState().ensureLoaded("ws-a");
    expect(useEngineStore.getState().byWorkspace["ws-a"].engineStatuses.code_search.state).toBe("warming");
    expect(getEngineBucket(useEngineStore.getState()).engineStatuses.code_search).toBeUndefined();

    useWorkspaceStore.setState({ activeWorkspaceId: "ws-a" });
    expect(getEngineBucket(useEngineStore.getState()).engineStatuses.code_search.state).toBe("warming");

    useWorkspaceStore.setState({ activeWorkspaceId: "ws-b" });
    expect(getEngineBucket(useEngineStore.getState()).engineStatuses).toEqual({});
    expect(useEngineStore.getState().byWorkspace["ws-a"].engineStatuses.code_search.state).toBe("warming");
  });
});
