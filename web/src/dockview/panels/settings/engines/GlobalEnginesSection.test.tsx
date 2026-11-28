import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DaemonEngines } from "../../../../api/workspace";
import { GlobalEnginesSection } from "./GlobalEnginesSection";

vi.mock("../../../../api/workspace", async (importOriginal) => {
  const actual =
    await importOriginal<typeof import("../../../../api/workspace")>();
  return {
    ...actual,
    getDaemonEngines: vi.fn(),
  };
});

import { getDaemonEngines } from "../../../../api/workspace";

const mockedDaemonEngines = vi.mocked(getDaemonEngines);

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
    shared_engines: {
      webfetch: { state: "warm", usable: "ready" } as never,
      websearch: { state: "stopped", usable: "stopped" } as never,
    },
    ...patch,
  };
}

describe("GlobalEnginesSection", () => {
  beforeEach(() => {
    mockedDaemonEngines.mockReset().mockResolvedValue(daemon());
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
    // The model status tag, and separately the shared webfetch engine.
    expect(screen.getAllByText("ready").length).toBeGreaterThanOrEqual(1);
  });

  it("shows the shared embed-worker process and its pid", async () => {
    render(<GlobalEnginesSection />);
    expect(await screen.findByText("Embed worker")).toBeTruthy();
    // One worker serves every workspace.
    expect(
      screen.getByText(
        "One shared worker serves the embedding model for every workspace.",
      ),
    ).toBeTruthy();
    expect(screen.getByText("running")).toBeTruthy();
    expect(screen.getByText("PID 4242")).toBeTruthy();
  });

  it("reports an idle worker when the model is missing", async () => {
    mockedDaemonEngines.mockResolvedValue(
      daemon({
        embedding_model: {
          model_dir: "",
          model_path: "",
          tokenizer_path: "",
          model_found: false,
          tokenizer_found: false,
          ready: false,
        },
        embed_worker: { alive: false, pid: null },
      }),
    );
    render(<GlobalEnginesSection />);
    expect(await screen.findByText("Embedding model")).toBeTruthy();
    expect(screen.getByText("not installed")).toBeTruthy();
    expect(screen.getByText("idle")).toBeTruthy();    expect(
      screen.getByText(
        "Semantic retrieval needs a one-time download from the Litecode GitHub release (sha256-verified).",
      ),
    ).toBeTruthy();
  });

  it("lists the shared webfetch / websearch engines", async () => {
    render(<GlobalEnginesSection />);
    expect(await screen.findByText("Shared engines")).toBeTruthy();
    expect(screen.getByText("webfetch")).toBeTruthy();
    expect(screen.getByText("websearch")).toBeTruthy();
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
