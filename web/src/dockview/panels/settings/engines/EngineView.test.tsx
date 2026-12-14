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
import type { WorkspaceEnginesDoc } from "../../../../api/settings";
import * as workspace from "../../../../api/workspace";
import { useSettingsStore } from "../../../../stores/settingsStore";

const WS = "ws-a";

const installServer = vi.spyOn(workspace, "installServer");
const getInstallStatus = vi.spyOn(workspace, "getInstallStatus");
const probeLspServers = vi.spyOn(workspace, "probeLspServers");
const saveEngines = vi.fn(async (_file: WorkspaceEnginesDoc) => undefined);

function detailFixture(patch?: Partial<EnginesDetail["lsp"]>): EnginesDetail {
  const ready = { state: "ready" as const, phase: null, chunks_done: 0, chunks_total: 0, chunks_pending: 0, files_pending: 0, error: null };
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

function bucket(patch: Record<string, unknown> = {}) {
  return {
    engines: {
      version: 1,
      lsp: { desired: false, servers: [] as string[] },
      retrieval: { desired: false },
    },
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
  saveEngines.mockReset().mockImplementation(async (file) => {
    useSettingsStore.setState({
      byWorkspace: { [WS]: bucket({ engines: file }) },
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

describe("EngineView LSP install poll", () => {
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

  it("probes language servers for its own workspace only", async () => {
    probeLspServers.mockResolvedValue([availableProbe]);
    render(<EngineView workspaceId={WS} detail={detailFixture()} onChanged={() => {}} />);
    await waitFor(() => {
      expect(probeLspServers).toHaveBeenCalledWith(WS);
    });
    expect(installServer).not.toHaveBeenCalled();
  });
});

describe("EngineView LSP persist vs stale detail", () => {
  it("does not clear servers when persist finishes before engines/detail refreshes", async () => {
    probeLspServers.mockResolvedValue([availableProbe]);
    const detail = detailFixture();
    render(<EngineView workspaceId={WS} detail={detail} onChanged={() => {}} />);

    fireEvent.click(
      await screen.findByRole("button", {
        name: /typescript server, disabled/i,
      }),
    );

    await waitFor(() => {
      expect(saveEngines).toHaveBeenCalledWith(
        expect.objectContaining({
          lsp: expect.objectContaining({ servers: ["typescript"] }),
        }),
        WS,
      );
    });

    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(saveEngines).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole("button", { name: /typescript server, enabled/i }),
    ).toBeTruthy();
  });

  it("does not ping-pong writes across overlapping detail snapshots", async () => {
    probeLspServers.mockResolvedValue([availableProbe]);
    const empty = detailFixture({ enabled: false, active: false });
    const enabled = detailFixture({ enabled: true, active: false });

    const { rerender } = render(
      <EngineView workspaceId={WS} detail={empty} onChanged={() => {}} />,
    );

    fireEvent.click(
      await screen.findByRole("button", {
        name: /typescript server, disabled/i,
      }),
    );
    await waitFor(() => {
      expect(saveEngines).toHaveBeenCalledTimes(1);
    });

    rerender(<EngineView workspaceId={WS} detail={enabled} onChanged={() => {}} />);
    rerender(<EngineView workspaceId={WS} detail={empty} onChanged={() => {}} />);
    rerender(<EngineView workspaceId={WS} detail={enabled} onChanged={() => {}} />);
    await new Promise((resolve) => setTimeout(resolve, 50));

    expect(saveEngines).toHaveBeenCalledTimes(1);
    expect(
      screen.getByRole("button", { name: /typescript server, enabled/i }),
    ).toBeTruthy();
  });

  it("keeps the switch on while warming and writes desire, not usable", async () => {
    probeLspServers.mockResolvedValue([availableProbe]);
    useSettingsStore.setState({
      byWorkspace: {
        [WS]: bucket({
          engines: {
            version: 1,
            lsp: { desired: true, servers: ["typescript"] },
            retrieval: { desired: false },
          },
        }),
      },
    });
    render(
      <EngineView
        workspaceId={WS}
        detail={detailFixture({ enabled: true, active: false })}
        onChanged={() => {}}
      />,
    );
    const lsp = screen.getByText("Language servers").closest("section");
    expect(lsp).toBeTruthy();
    const control = within(lsp as HTMLElement).getByTestId(
      "workspace-lsp-toggle",
    ) as HTMLButtonElement;
    expect(control.getAttribute("aria-checked")).toBe("true");
    expect(control.disabled).toBe(false);

    fireEvent.click(control);
    await waitFor(() => {
      expect(saveEngines).toHaveBeenCalledWith(
        expect.objectContaining({
          lsp: { desired: false, servers: ["typescript"] },
        }),
        WS,
      );
    });
    await waitFor(() => {
      expect(control.getAttribute("aria-checked")).toBe("false");
    });
    fireEvent.click(control);
    await waitFor(() => {
      expect(saveEngines).toHaveBeenCalledTimes(2);
      expect(saveEngines).toHaveBeenLastCalledWith(
        expect.objectContaining({
          lsp: { desired: true, servers: ["typescript"] },
        }),
        WS,
      );
    });
  });

  it("disables the switch when no enabled server is installed, and never turns on empty", async () => {
    probeLspServers.mockResolvedValue([availableProbe]);
    render(
      <EngineView
        workspaceId={WS}
        detail={detailFixture()}
        onChanged={() => {}}
      />,
    );
    const control = screen.getByTestId(
      "workspace-lsp-toggle",
    ) as HTMLButtonElement;
    expect(control.disabled).toBe(true);
    fireEvent.click(control);
    await new Promise((resolve) => setTimeout(resolve, 50));
    expect(control.getAttribute("aria-checked")).toBe("false");
    expect(saveEngines).not.toHaveBeenCalled();
  });
});

describe("EngineView embed model (moved to the global page)", () => {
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
    // The workspace page owns index + LSP only; retrieval still has to be
    // wanted for the missing-model hint to render.
    useSettingsStore.setState({
      byWorkspace: {
        [WS]: bucket({
          engines: {
            version: 1,
            lsp: { desired: false, servers: [] },
            retrieval: { desired: true },
          },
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

  it("disables workspace retrieval toggle when global engine does not accept desire, and toggles when accepted", async () => {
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
            global_enabled: true,
          },
        }}
        onChanged={() => {}}
      />,
    );
    expect(toggle.disabled).toBe(false);
    fireEvent.click(toggle);
    await waitFor(() => expect(saveEngines).toHaveBeenCalledTimes(1));
    expect(saveEngines.mock.calls[0][0].retrieval.desired).toBe(true);
  });
});
