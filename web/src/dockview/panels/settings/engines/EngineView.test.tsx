import {
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { EngineView } from "./EngineView";
import type { EnginesDetail } from "../../../../api/workspace";
import type {
  WorkspaceEnginesDoc,
  WorkspaceEnginesPatch,
} from "../../../../api/settings";
import * as workspace from "../../../../api/workspace";
import { useSettingsStore } from "../../../../stores/settingsStore";

const WS = "ws-a";

const installServer = vi.spyOn(workspace, "installServer");
const getInstallStatus = vi.spyOn(workspace, "getInstallStatus");
const probeLspServers = vi.spyOn(workspace, "probeLspServers");
const saveEngines = vi.fn(
  async (_patch: WorkspaceEnginesPatch, _wsId: string) => undefined,
);

function detailFixture(patch?: Partial<EnginesDetail["lsp"]>): EnginesDetail {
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
      enabled: false,
      global_enabled: true,
      model_ready: false,
      available: false,
      state: "stopped",
      error: null,
      worker_alive: false,
      total: ready,
      code: ready,
    },
    lsp: {
      enabled: false,
      auto_install: false,
      active: false,
      pids: [],
      installs: {},
      ...patch,
    },
  };
}

function makeProbe(status: "available" | "missing") {
  return {
    id: "typescript",
    command: "tsc",
    sources: ["npx"],
    status,
    install_hint: null,
    size_hint: null,
    installed_version: null,
    error: null,
    managed_path: null,
    official_url: null,
  };
}

const availableProbe = makeProbe("available");

function enginesDoc(
  patch: Partial<WorkspaceEnginesDoc> = {},
): WorkspaceEnginesDoc {
  return {
    retrieval_override: false,
    lsp_override: false,
    retrieval_enabled: false,
    lsp_enabled: false,
    global_retrieval_enabled: true,
    global_lsp_enabled: true,
    ...patch,
  };
}

function bucket(patch: Record<string, unknown> = {}) {
  return {
    engines: enginesDoc(),
    excludes: null,
    layer: null,
    mcpDefs: [],
    mcpRuntime: {},
    docClock: {},
    loading: false,
    error: null,
    ...patch,
  };
}

beforeEach(() => {
  saveEngines.mockReset().mockImplementation(async (patch) => {
    const prev =
      useSettingsStore.getState().byWorkspace[WS]?.engines ?? enginesDoc();
    const nextRet =
      patch.retrieval_override !== undefined
        ? patch.retrieval_override
        : prev.retrieval_override;
    const nextLsp =
      patch.lsp_override !== undefined ? patch.lsp_override : prev.lsp_override;
    useSettingsStore.setState({
      byWorkspace: {
        [WS]: bucket({
          engines: {
            ...prev,
            retrieval_override: nextRet,
            lsp_override: nextLsp,
            retrieval_enabled: prev.global_retrieval_enabled && (nextRet ?? true),
            lsp_enabled: nextLsp ?? prev.global_lsp_enabled,
          },
        }),
      },
    });
  });
  useSettingsStore.setState({
    persistByDoc: {},
    byWorkspace: { [WS]: bucket() },
    saveEngines,
  });
  probeLspServers.mockReset().mockResolvedValue([]);
});

afterEach(() => {
  cleanup();
  vi.clearAllMocks();
});

describe("EngineView retrieval & LSP install", () => {
  it("renders retrieval section without crashing on current API shape", () => {
    probeLspServers.mockResolvedValue([]);
    render(<EngineView workspaceId={WS} detail={detailFixture()} onChanged={() => {}} />);
    expect(screen.getByText("Semantic retrieval")).toBeTruthy();
    expect(screen.queryByText("cuda")).toBeNull();
  });

  it("shows a cuda tag only when the worker reports cuda-ort", () => {
    probeLspServers.mockResolvedValue([]);
    const detail = detailFixture();
    detail.retrieval.embed_device = "cpu-ort";
    const { rerender } = render(
      <EngineView workspaceId={WS} detail={detail} onChanged={() => {}} />,
    );
    expect(screen.queryByText("cuda")).toBeNull();
    rerender(
      <EngineView
        workspaceId={WS}
        detail={{
          ...detail,
          retrieval: { ...detail.retrieval, embed_device: "cuda-ort" },
        }}
        onChanged={() => {}}
      />,
    );
    expect(screen.getByText("cuda")).toBeTruthy();
  });

  it("stops polling after unmount (no setState on unmounted view)", async () => {
    const user = userEvent.setup();
    installServer.mockResolvedValue({
      task_id: "task-1",
      server_id: "typescript",
      status: "installing",
      progress: { downloaded_bytes: 1, total_bytes: 10 },
    });
    getInstallStatus.mockResolvedValue({
      task_id: "task-1",
      server_id: "typescript",
      status: "installing",
      progress: { downloaded_bytes: 2, total_bytes: 10 },
    });
    probeLspServers.mockResolvedValue([makeProbe("missing")]);

    const { unmount } = render(
      <EngineView workspaceId={WS} detail={detailFixture()} onChanged={() => {}} />,
    );

    await user.click(await screen.findByRole("button", { name: /install/i }));
    await vi.waitFor(() => {
      expect(installServer).toHaveBeenCalledTimes(1);
      expect(getInstallStatus).toHaveBeenCalled();
    });

    const callsBeforeUnmount = getInstallStatus.mock.calls.length;
    unmount();

    await new Promise((resolve) => setTimeout(resolve, 900));
    expect(getInstallStatus.mock.calls.length).toBe(callsBeforeUnmount);
  });

  it("probes language servers for its own workspace only without per-language toggle switches", async () => {
    probeLspServers.mockResolvedValue([availableProbe]);
    render(<EngineView workspaceId={WS} detail={detailFixture()} onChanged={() => {}} />);
    await waitFor(() => {
      expect(probeLspServers).toHaveBeenCalledWith(WS);
    });
    expect(screen.queryByRole("button", { name: /typescript server/i })).toBeNull();
    expect(installServer).not.toHaveBeenCalled();
  });

  it("toggles workspace LSP via a single switch independently of global default", async () => {
    useSettingsStore.setState({
      byWorkspace: {
        [WS]: bucket({
          engines: enginesDoc({
            global_lsp_enabled: false,
            lsp_override: null,
            lsp_enabled: false,
          }),
        }),
      },
    });
    render(<EngineView workspaceId={WS} detail={detailFixture()} onChanged={() => {}} />);
    const control = screen.getByTestId("workspace-lsp-toggle") as HTMLButtonElement;
    expect(control.disabled).toBe(false);
    expect(control.getAttribute("aria-checked")).toBe("false");

    fireEvent.click(control);
    await waitFor(() => {
      expect(saveEngines).toHaveBeenCalledWith({ lsp_override: true }, WS);
    });
    await waitFor(() => {
      expect(control.getAttribute("aria-checked")).toBe("true");
    });

    fireEvent.click(control);
    await waitFor(() => {
      expect(saveEngines).toHaveBeenLastCalledWith({ lsp_override: null }, WS);
    });
  });
});

describe("EngineView embed model & master gate", () => {
  const MISSING = "embed model not installed: download it in Settings → Engines";

  function missingModel(): EnginesDetail {
    const detail = detailFixture();
    detail.retrieval = {
      ...detail.retrieval,
      enabled: true,
      global_enabled: true,
      available: false,
      state: "failed",
      error: MISSING,
      model_ready: false,
    };
    return detail;
  }

  it("never offers the download here: it points at Global › Engines", () => {
    useSettingsStore.setState({
      byWorkspace: {
        [WS]: bucket({
          engines: enginesDoc({
            retrieval_override: null,
            retrieval_enabled: true,
          }),
        }),
      },
    });
    render(<EngineView workspaceId={WS} detail={missingModel()} onChanged={() => {}} />);
    const retrieval = screen.getByText("Semantic retrieval").closest("section");
    const view = within(retrieval as HTMLElement);
    expect(
      view.queryByRole("group", { name: "Embedding model download" }),
    ).toBeNull();
    expect(
      view.getAllByText(
        "Embedding model missing — install it from Global › Engines.",
      ).length,
    ).toBeGreaterThanOrEqual(1);
    expect(view.getByText("needs model")).toBeTruthy();
  });

  it("disables workspace retrieval toggle when global master gate or model is not ready, and writes sparse patch when accepted", async () => {
    const { rerender } = render(
      <EngineView
        workspaceId={WS}
        detail={{
          ...detailFixture(),
          retrieval: {
            ...detailFixture().retrieval,
            model_ready: false,
            global_enabled: true,
          },
        }}
        onChanged={() => {}}
      />,
    );
    const toggle = screen.getByTestId("workspace-retrieval-toggle") as HTMLButtonElement;
    expect(toggle.disabled).toBe(true);

    rerender(
      <EngineView
        workspaceId={WS}
        detail={{
          ...detailFixture(),
          retrieval: {
            ...detailFixture().retrieval,
            model_ready: true,
            global_enabled: false,
          },
        }}
        onChanged={() => {}}
      />,
    );
    expect(toggle.disabled).toBe(true);
    expect(screen.getByText(/disabled globally/i)).toBeTruthy();

    rerender(
      <EngineView
        workspaceId={WS}
        detail={{
          ...detailFixture(),
          retrieval: {
            ...detailFixture().retrieval,
            model_ready: true,
            global_enabled: true,
          },
        }}
        onChanged={() => {}}
      />,
    );
    expect(toggle.disabled).toBe(false);
    fireEvent.click(toggle);
    await waitFor(() => expect(saveEngines).toHaveBeenCalledTimes(1));
    expect(saveEngines).toHaveBeenCalledWith({ retrieval_override: null }, WS);
  });
});
