import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import type { IDockviewPanelProps } from "dockview-react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  getEnginesDetail,
  retrievalSearch,
  type EnginesDetail,
} from "../../api/workspace";
import { SearchPanel } from "./SearchPanel";

vi.mock("../../api/workspace", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../api/workspace")>();
  return {
    ...actual,
    getEnginesDetail: vi.fn(),
    retrievalSearch: vi.fn(),
  };
});

const mockedGetEnginesDetail = vi.mocked(getEnginesDetail);
const mockedRetrievalSearch = vi.mocked(retrievalSearch);

function engines(retrieval: {
  desired: boolean;
  global_enabled: boolean;
  usable: "stopped" | "unavailable" | "warming" | "ready";
}): EnginesDetail {
  const ready = {
    state: "ready" as const,
    phase: null,
    chunks_done: 0,
    chunks_total: 0,
    chunks_pending: 0,
    files_pending: 0,
    error: null,
  };
  return {
    retrieval: {
      enabled: retrieval.desired,
      global_enabled: retrieval.global_enabled,
      model_ready: retrieval.usable !== "unavailable",
      available: retrieval.usable === "ready",
      state:
        retrieval.usable === "warming"
          ? "warming"
          : retrieval.usable === "ready"
            ? "warm"
            : retrieval.usable === "unavailable"
              ? "failed"
              : "stopped",
      worker_alive: retrieval.usable === "ready",
      embed_device: "cpu-ort",
      total: ready,
      code: ready,
    },
    lsp: {
      enabled: false,
      auto_install: false,
      active: false,
      pids: [],
      installs: {},
    },
  };
}

function renderPanel() {
  return render(
    <SearchPanel {...({} as unknown as IDockviewPanelProps)} />,
  );
}

async function typeQuery(value: string) {
  const input = screen.getAllByRole("textbox")[0];
  fireEvent.change(input, { target: { value } });
  await act(async () => {});
}

beforeEach(() => {
  mockedGetEnginesDetail.mockReset();
  mockedRetrievalSearch.mockReset();
  mockedRetrievalSearch.mockResolvedValue({ text: [] } as never);
});

afterEach(cleanup);

describe("SearchPanel semantic lane", () => {
  it("shows the semantic lane with a spinner while the engine is warming", async () => {
    mockedGetEnginesDetail.mockResolvedValue(
      engines({ desired: true, global_enabled: true, usable: "warming" }),
    );
    renderPanel();
    await waitFor(() => expect(mockedGetEnginesDetail).toHaveBeenCalled());
    await act(async () => {});

    await typeQuery("needle");

    expect(screen.getByText("Semantic")).toBeTruthy();
    expect(screen.getByText("Text")).toBeTruthy();
    expect(document.querySelector(".animate-spin")).not.toBeNull();
    expect(screen.queryByText("No matches")).toBeNull();
  });

  it("hides the semantic lane when the engine is off", async () => {
    mockedGetEnginesDetail.mockResolvedValue(
      engines({ desired: false, global_enabled: true, usable: "stopped" }),
    );
    renderPanel();
    await waitFor(() => expect(mockedGetEnginesDetail).toHaveBeenCalled());
    await act(async () => {});

    await typeQuery("needle");

    expect(screen.getByText("Text")).toBeTruthy();
    expect(screen.queryByText("Semantic")).toBeNull();
  });

  it("renders semantic result cards before text result cards", async () => {
    mockedGetEnginesDetail.mockResolvedValue(
      engines({ desired: true, global_enabled: true, usable: "ready" }),
    );
    mockedRetrievalSearch.mockImplementation(async (args) => {
      if (args.include_semantic) {
        return {
          text: [],
          semantic: [
            { path: "semantic.ts", start_line: 1, summary: "semantic hit" },
          ],
        } as never;
      }
      return {
        text: [{ path: "text.ts", start_line: 1, summary: "text hit" }],
      } as never;
    });
    renderPanel();
    await waitFor(() => expect(mockedGetEnginesDetail).toHaveBeenCalled());
    await act(async () => {});

    await typeQuery("needle");
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 3100));
    });

    const cards = Array.from(document.querySelectorAll(".search-foldcard"));
    const semanticIndex = cards.findIndex((card) =>
      card.textContent?.includes("semantic.ts"),
    );
    const textIndex = cards.findIndex((card) =>
      card.textContent?.includes("text.ts"),
    );
    expect(semanticIndex).toBeGreaterThanOrEqual(0);
    expect(textIndex).toBeGreaterThan(semanticIndex);
  });

  it("does not re-fire semantic search when toggling text-only filters (wholeWord/isRegex)", async () => {
    vi.useFakeTimers();
    try {
      mockedGetEnginesDetail.mockResolvedValue(
        engines({ desired: true, global_enabled: true, usable: "ready" }),
      );
      mockedRetrievalSearch.mockResolvedValue({
        text: [{ path: "text.ts", start_line: 1, summary: "text hit" }],
        semantic: [{ path: "sem.ts", start_line: 1, summary: "sem hit" }],
      } as never);

      renderPanel();
      await act(async () => {
        await Promise.resolve();
      });

      const input = screen.getAllByRole("textbox")[0];
      fireEvent.change(input, { target: { value: "needle" } });
      await act(async () => {
        vi.advanceTimersByTime(3100);
        await Promise.resolve();
      });

      const semCallsBefore = mockedRetrievalSearch.mock.calls.filter(
        ([args]) => args.include_semantic,
      ).length;
      expect(semCallsBefore).toBe(1);

      // Toggling wholeWord ("Ab") and regex (".*") must only re-run text search, never semantic.
      fireEvent.click(screen.getByText("Ab"));
      fireEvent.click(screen.getByText(".*"));
      await act(async () => {
        vi.advanceTimersByTime(3500);
        await Promise.resolve();
      });

      const semCallsAfter = mockedRetrievalSearch.mock.calls.filter(
        ([args]) => args.include_semantic,
      ).length;
      expect(semCallsAfter).toBe(1);
    } finally {
      vi.useRealTimers();
    }
  });
});
