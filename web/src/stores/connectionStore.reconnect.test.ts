import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

type Opts = { onConnectionChange: (s: string) => void };
const captured: { opts: Opts | null } = { opts: null };
const sendJsonRpc = vi.fn();

vi.mock("../api/agentWs", () => ({
  AgentWsClient: class {
    constructor(opts: Opts) {
      captured.opts = opts;
    }
    connect() {}
    disconnect() {}
    send() {}
    isConnected() {
      return true;
    }
    sendJsonRpc(...args: unknown[]) {
      return sendJsonRpc(...args);
    }
  },
}));
vi.mock("../api/auth", () => ({
  getAuthToken: () => "test-token",
  getActiveWorkspaceId: () => undefined,
  setActiveWorkspaceId: () => {},
}));

import { useBotStore } from "./botStore";
import { useConnectionStore } from "./connectionStore";
import { useEngineStore } from "./engineStore";
import { useSessionStore } from "./sessionStore";
import { useWorkspaceStore } from "./workspaceStore";
import {
  resetCentreSettleForTests,
  settleCentre,
  whenCentreSettled,
} from "../lib/centreSettle";

const originalOnHello = useSessionStore.getState().onHello;

beforeEach(() => {
  captured.opts = null;
  sendJsonRpc.mockReset();
  resetCentreSettleForTests();
  useSessionStore.setState({
    byWorkspace: {},
    rosterHydrated: false,
    rosterError: null,
    onHello: vi.fn(),
  });
  useBotStore.setState({ byWorkspace: {} });
  useWorkspaceStore.setState({ workspaces: [], activeWorkspaceId: null, booted: false });
  useConnectionStore.getState().init();
});

afterEach(() => {
  useConnectionStore.getState().destroy();
  useSessionStore.setState({ onHello: originalOnHello });
  resetCentreSettleForTests();
});

const change = (s: string) => captured.opts!.onConnectionChange(s);

describe("Daemon-pushed roster on connect/reconnect (zero client pull storm)", () => {
  it("does not issue legacy session/list RPC on connected; hydrates from daemon/roster push", () => {
    expect(captured.opts).not.toBeNull();
    change("connected");
    expect(sendJsonRpc).not.toHaveBeenCalled();

    useConnectionStore.getState().dispatchEnvelope({
      method: "daemon/roster",
      params: {
        workspaces: [
          {
            workspace_id: "ws-1",
            root: "/repo/1",
            display_name: "One",
            last_opened_at: 1,
            pinned: true,
            sort_index: 0,
            mounted: true,
            is_default: true,
            active_turns: false,
          },
        ],
        rosters: [
          {
            workspace_id: "ws-1",
            mounted: true,
            sessions: [
              {
                id: "s-1",
                project: "/repo/1",
                updated_at: 10,
                preview: "hello",
                running: false,
                turn: null,
                agent_id: "default",
                api_model_id: "m",
              },
            ],
            folders: [{ id: "f-1", name: "Work", sort_order: 0 }],
            bots: [],
          },
        ],
      },
    } as never);

    expect(useSessionStore.getState().rosterHydrated).toBe(true);
    expect(useSessionStore.getState().byWorkspace["ws-1"]?.sessions.map((s) => s.id)).toEqual([
      "s-1",
    ]);
    expect(useSessionStore.getState().byWorkspace["ws-1"]?.folders.map((f) => f.id)).toEqual([
      "f-1",
    ]);
    expect(useWorkspaceStore.getState().workspaces.map((w) => w.workspace_id)).toEqual(["ws-1"]);
  });
});

const flush = () => new Promise((r) => setTimeout(r, 0));

describe("WP-170 startup order: centre settle on transport failure (path C)", () => {
  it("C1 a failed socket (reconnecting, no hello) settles the centre", async () => {
    let done = false;
    void whenCentreSettled().then(() => {
      done = true;
    });
    change("connecting");
    await flush();
    expect(done).toBe(false);
    change("reconnecting");
    await flush();
    expect(done).toBe(true);
  });

  it("C2 disconnected also settles; a later reconnect does not wait again", async () => {
    change("disconnected");
    await whenCentreSettled();
    const ensureLoaded = vi.fn(async () => {});
    useEngineStore.setState({ ensureLoaded });
    change("connected");
    useConnectionStore.getState().dispatchEnvelope({
      method: "server/hello",
      params: { workspace_id: "w", project: "p" },
    } as never);
    await flush();
    await flush();
    expect(ensureLoaded).toHaveBeenCalledTimes(1);
  });

  it("C3 hello does not fetch engines until the centre settles", async () => {
    const ensureLoaded = vi.fn(async () => {});
    useEngineStore.setState({ ensureLoaded });
    change("connected");
    useConnectionStore.getState().dispatchEnvelope({
      method: "server/hello",
      params: { workspace_id: "w", project: "p" },
    } as never);
    await flush();
    expect(ensureLoaded).not.toHaveBeenCalled();
    settleCentre();
    await flush();
    await flush();
    expect(ensureLoaded).toHaveBeenCalledTimes(1);
  });
});
