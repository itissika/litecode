import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, render, screen } from "@testing-library/react";

import { ErrorBoundary } from "../components/ErrorBoundary";
import { setActiveWorkspaceId } from "./auth";
import { fetchLayer, putLayerModels, SettingsApiError } from "./settings";
import { getDaemonEngines, getEnginesDetail, installServer } from "./workspace";

function jsonResponse(body: unknown, status = 200): Response {
  return {
    ok: status >= 200 && status < 300,
    status,
    json: async () => body,
    text: async () => JSON.stringify(body),
  } as unknown as Response;
}

afterEach(() => {
  cleanup();
  setActiveWorkspaceId(undefined);
  vi.unstubAllGlobals();
});

describe("API envelope & scope contracts", () => {
  it("fetchLayer decodes Rust flattened ok_json(LayerResponse) and omits X-Workspace-Id globally", async () => {
    setActiveWorkspaceId("ws-ambient");
    const fetchMock = vi.fn().mockResolvedValue(
      jsonResponse({
        ok: true,
        scope: "global",
        dir: "/global",
        agents: [
          {
            id: "default",
            role: "primary",
            description: "Default",
            model_ref: "openai/gpt-5",
            effective_model_ref: "openai/gpt-5",
            inherited: false,
          },
        ],
        models: { default: "openai/gpt-5" },
        effective_models: { default: "openai/gpt-5" },
        extensions: [],
        rules: [],
        skills: [],
        plugins: [],
        errors: [],
      }),
    );
    vi.stubGlobal("fetch", fetchMock);

    const layer = await fetchLayer();
    expect(layer.scope).toBe("global");
    expect(layer.agents).toHaveLength(1);
    expect(layer.errors).toEqual([]);
    const headers = fetchMock.mock.calls[0]?.[1]?.headers as Headers;
    expect(headers.get("X-Workspace-Id")).toBeNull();
  });

  it("putLayerModels surfaces 409 turn_in_progress as SettingsApiError.isTurnBlocked", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValue(
        jsonResponse({ ok: false, error: "turn_in_progress" }, 409),
      ),
    );
    await expect(putLayerModels({}, "ws-a")).rejects.toMatchObject({
      name: "SettingsApiError",
      status: 409,
      code: "turn_in_progress",
      isTurnBlocked: true,
    } satisfies Partial<SettingsApiError>);
  });

  it("getEnginesDetail & getDaemonEngines & installServer decode nested { ok, data } envelopes", async () => {
    const ready = {
      state: "ready",
      phase: null,
      chunks_done: 12,
      chunks_total: 12,
      chunks_pending: 0,
      files_pending: 0,
      error: null,
    };
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        jsonResponse({
          ok: true,
          data: {
            retrieval: {
              enabled: true,
              global_enabled: true,
              model_ready: true,
              available: true,
              state: "warm",
              worker_alive: true,
              total: ready,
              code: ready,
            },
            lsp: {
              enabled: true,
              auto_install: false,
              active: true,
              pids: [1234],
              installs: {},
            },
          },
        }),
      )
      .mockResolvedValueOnce(
        jsonResponse({
          ok: true,
          data: {
            embedding_model: {
              model_dir: "C:\\models",
              model_path: "C:\\models\\model.onnx",
              tokenizer_path: "C:\\models\\tokenizer.json",
              model_found: false,
              tokenizer_found: false,
              ready: false,
            },
            embed_worker: { alive: false, pid: null },
            daemon_running: false,
            retrieval_enabled: true,
            lsp_default_enabled: true,
            retrieval_accepted: false,
          },
        }),
      )
      .mockResolvedValueOnce(
        jsonResponse({
          ok: true,
          data: {
            task_id: "rust-analyzer",
            server_id: "rust-analyzer",
            status: "installing",
            progress: { downloaded_bytes: 100, total_bytes: 200 },
          },
        }),
      );
    vi.stubGlobal("fetch", fetchMock);

    const detail = await getEnginesDetail("ws-a");
    expect(detail.retrieval.available).toBe(true);
    expect(detail.lsp.pids).toEqual([1234]);

    const daemon = await getDaemonEngines();
    expect(daemon.retrieval_enabled).toBe(true);

    const task = await installServer("rust-analyzer", "ws-a");
    expect(task.status).toBe("installing");
    expect(task.progress?.downloaded_bytes).toBe(100);
  });

  it("ErrorBoundary isolates a crashing child card without unmounting siblings", () => {
    const errSpy = vi.spyOn(console, "error").mockImplementation(() => undefined);
    function Boom(): never {
      throw new Error("simulated contract crash");
    }
    render(
      <div>
        <ErrorBoundary label="Engines" compact>
          <Boom />
        </ErrorBoundary>
        <div data-testid="sibling">still alive</div>
      </div>,
    );
    expect(screen.getByRole("alert").textContent).toContain("Engines failed to render");
    expect(screen.getByTestId("sibling").textContent).toBe("still alive");
    errSpy.mockRestore();
  });
});