import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DaemonEngines } from "../../../../api/workspace";
import { GlobalEnginesSection } from "./GlobalEnginesSection";

vi.mock("../../../../api/workspace", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("../../../../api/workspace")>();
  return {
    ...actual,
    getDaemonEngines: vi.fn(),
    setGlobalRetrievalEnabled: vi.fn(),
    setGlobalLspDefaultEnabled: vi.fn(),
  };
});

import {
  getDaemonEngines,
  setGlobalLspDefaultEnabled,
  setGlobalRetrievalEnabled,
} from "../../../../api/workspace";

const mockedDaemonEngines = vi.mocked(getDaemonEngines);
const mockedSetRetrieval = vi.mocked(setGlobalRetrievalEnabled);
const mockedSetLspDefault = vi.mocked(setGlobalLspDefaultEnabled);

function daemon(patch: Partial<DaemonEngines> = {}): DaemonEngines {
  return {
    embedding_model: {
      model_dir: "C:\\cache\\embed",
      model_path: "C:\\cache\\embed\\model.onnx",
      tokenizer_path: "C:\\cache\\embed\\tokenizer.json",
      model_found: true,
      tokenizer_found: true,
      ready: true,
    },
    embed_worker: { alive: true, pid: 4242 },
    daemon_running: true,
    retrieval_enabled: true,
    lsp_default_enabled: true,
    retrieval_accepted: true,
    ...patch,
  };
}

describe("GlobalEnginesSection", () => {
  beforeEach(() => {
    mockedDaemonEngines.mockReset().mockResolvedValue(daemon());
    mockedSetRetrieval.mockReset().mockResolvedValue(daemon({ retrieval_enabled: false, embed_worker: { alive: false, pid: null }, retrieval_accepted: false }));
    mockedSetLspDefault.mockReset().mockResolvedValue(daemon({ lsp_default_enabled: false }));
    delete window.litecode;
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
    delete window.litecode;
  });

  it("reads the daemon substrate, not a workspace settings document", async () => {
    render(<GlobalEnginesSection />);
    expect(await screen.findByText("Embedding model")).toBeTruthy();
    expect(mockedDaemonEngines).toHaveBeenCalledTimes(1);
    expect(screen.getByText("ready")).toBeTruthy();
    expect(screen.getByText("C:\\cache\\embed")).toBeTruthy();
  });

  it("shows the shared embed-worker process and its pid", async () => {
    render(<GlobalEnginesSection />);
    expect(await screen.findByText("Embed worker")).toBeTruthy();
    expect(screen.getByText("running")).toBeTruthy();
    expect(screen.getByText("PID 4242")).toBeTruthy();
  });

  it("reports an idle worker and CLI hint when the model is missing outside desktop", async () => {
    mockedDaemonEngines.mockResolvedValue(
      daemon({
        embedding_model: {
          model_dir: "C:\\cache\\embed",
          model_path: "C:\\cache\\embed\\model.onnx",
          tokenizer_path: "C:\\cache\\embed\\tokenizer.json",
          model_found: false,
          tokenizer_found: false,
          ready: false,
        },
        embed_worker: { alive: false, pid: null },
        retrieval_accepted: false,
      }),
    );
    render(<GlobalEnginesSection />);
    expect(await screen.findByText("Embedding model")).toBeTruthy();
    expect(screen.getByText("not installed")).toBeTruthy();
    expect(screen.getByText("idle")).toBeTruthy();
    expect(screen.getByText(/litecode-tools setup-model/)).toBeTruthy();
  });

  it("toggles both global retrieval master gate and default LSP preference", async () => {
    render(<GlobalEnginesSection />);
    const retToggle = await screen.findByTestId("global-retrieval-toggle");
    fireEvent.click(retToggle);
    await waitFor(() => expect(mockedSetRetrieval).toHaveBeenCalledWith(false));

    const lspToggle = screen.getByTestId("global-lsp-default-toggle");
    fireEvent.click(lspToggle);
    await waitFor(() => expect(mockedSetLspDefault).toHaveBeenCalledWith(false));
  });

  it("refetches on the shared engines-changed event", async () => {
    const { ENGINES_CHANGED_EVENT } = await import("./embedInstall");
    render(<GlobalEnginesSection />);
    expect(await screen.findByText("Embedding model")).toBeTruthy();
    expect(mockedDaemonEngines).toHaveBeenCalledTimes(1);

    await import("react").then(({ act }) =>
      act(async () => {
        window.dispatchEvent(new Event(ENGINES_CHANGED_EVENT));
      }),
    );
    expect(mockedDaemonEngines).toHaveBeenCalledTimes(2);
  });

  it("surfaces a daemon error without losing the page title", async () => {
    mockedDaemonEngines.mockRejectedValue(new Error("daemon down"));
    render(<GlobalEnginesSection />);
    expect(await screen.findByText("daemon down")).toBeTruthy();
    expect(screen.getAllByText("Engines").length).toBeGreaterThan(0);
  });

  it("offers a manual refresh", async () => {
    render(<GlobalEnginesSection />);
    const button = await screen.findByRole("button", {
      name: "Refresh status",
    });
    expect(mockedDaemonEngines).toHaveBeenCalledTimes(1);
    fireEvent.click(button);
    expect(mockedDaemonEngines).toHaveBeenCalledTimes(2);
  });
});
