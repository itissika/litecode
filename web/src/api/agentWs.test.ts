import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { AgentWsClient } from "./agentWs";

/** Capture the URL passed to `new WebSocket`. */
let wsUrl: string | null = null;
let sendSpy: ReturnType<typeof vi.fn<() => void>> | null = null;
let socketsCreated = 0;

class MockWebSocket {
  static OPEN = 1;
  static CLOSED = 3;
  readyState = 0;
  onopen: (() => void) | null = null;
  onmessage: ((ev: { data: unknown }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  constructor(url: string) {
    socketsCreated += 1;
    wsUrl = url;
    sendSpy = vi.fn();
  }
  send(_payload: string): void {
    sendSpy?.();
  }
  close(): void {
    if (this.readyState === MockWebSocket.CLOSED) return;
    this.readyState = MockWebSocket.CLOSED;
    this.onclose?.();
  }
}

const HELLO = JSON.stringify({
  jsonrpc: "2.0",
  method: "server/hello",
  params: { project: "p", workspace_id: "w" },
});

function openAndHello(client: AgentWsClient): MockWebSocket {
  client.connect();
  const ws = (client as unknown as { ws: MockWebSocket }).ws;
  ws.readyState = MockWebSocket.OPEN;
  ws.onopen?.();
  ws.onmessage?.({ data: HELLO });
  return ws;
}

beforeEach(() => {
  wsUrl = null;
  sendSpy = null;
  socketsCreated = 0;
  vi.useFakeTimers();
  vi.stubGlobal("WebSocket", MockWebSocket);
});

afterEach(() => {
  vi.clearAllTimers();
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

describe("AgentWsClient buildConnectUrl (G3)", () => {
  it("keeps the auth token in the WS handshake query and preserves existing params", () => {
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws?session=s1",
      authToken: "tok-123",
      onEnvelope: () => {},
    });
    client.connect();
    expect(wsUrl).not.toBeNull();
    const url = new URL(wsUrl!);
    expect(url.searchParams.get("token")).toBe("tok-123");
    expect(url.searchParams.get("session")).toBe("s1");
    expect(url.searchParams.get("workspace_id")).toBeNull();
  });

  it("stamps top-level workspace_id on multiplexed JSON-RPC envelopes", () => {
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      authToken: "tok-123",
      onEnvelope: () => {},
    });
    const ws = openAndHello(client);
    const sent: string[] = [];
    ws.send = (payload: string) => {
      sent.push(payload);
    };
    void client.sendJsonRpc("bot/list", {}, "ws_b").catch(() => {});
    const parsed = JSON.parse(sent[0]!);
    expect(parsed.method).toBe("bot/list");
    expect(parsed.workspace_id).toBe("ws_b");
  });
});

describe("AgentWsClient auth (WP-159)", () => {
  it("does not send an auth frame after the socket opens; the token rides the handshake URL", () => {
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      authToken: "tok-123",
      onEnvelope: () => {},
    });
    client.connect();
    const ws = (client as unknown as { ws: MockWebSocket }).ws;
    const sent: string[] = [];
    ws.send = (payload: string) => {
      sent.push(payload);
    };
    ws.readyState = MockWebSocket.OPEN;
    ws.onopen?.();
    expect(new URL(wsUrl!).searchParams.get("token")).toBe("tok-123");
    expect(sent.some((p) => JSON.parse(p).method === "auth")).toBe(false);
  });
});

describe("AgentWsClient send error surfacing (FE-10)", () => {
  it("reports an explicit error when the socket is not open", () => {
    const onError = vi.fn();
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope: () => {},
      onError,
    });
    // No connect() → ws is null → not open.
    client.send("session/list", {});
    expect(onError).toHaveBeenCalledWith("WebSocket not connected");
  });

  it("reports an explicit error when ws.send throws", () => {
    const onError = vi.fn();
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope: () => {},
      onError,
    });
    // Force the socket to appear open, then make send() throw.
    const throwingWs = new MockWebSocket("ws://x");
    throwingWs.readyState = 1; // OPEN
    (client as unknown as { ws: MockWebSocket }).ws = throwingWs;
    sendSpy!.mockImplementation(() => {
      throw new Error("socket closing");
    });

    client.send("session/list", {});
    expect(onError).toHaveBeenCalledWith(
      "WebSocket send failed: socket closing",
    );
  });
});

describe("AgentWsClient incoming frames", () => {
  const workspaceChanged = {
    jsonrpc: "2.0",
    method: "workspace/changed",
    params: { kind: "modified", paths: ["src/a.rs"] },
  };
  const workspaceChangedJson = JSON.stringify(workspaceChanged);

  function connectedClient(
    onEnvelope: (env: unknown) => void,
    onError: (e: string) => void,
  ) {
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope,
      onError,
    });
    client.connect();
    const ws = (client as unknown as { ws: MockWebSocket }).ws;
    expect(ws.onmessage).toBeTypeOf("function");
    return ws;
  }

  it("dispatches a complete notification with no trailing newline", () => {
    const onEnvelope = vi.fn();
    const onError = vi.fn();
    const ws = connectedClient(onEnvelope, onError);
    ws.onmessage?.({ data: workspaceChangedJson });
    expect(onError).not.toHaveBeenCalled();
    expect(onEnvelope).toHaveBeenCalledWith(workspaceChanged);
  });

  it("delivers a buffer/load larger than the partial-frame cap", () => {
    const onEnvelope = vi.fn();
    const onError = vi.fn();
    const ws = connectedClient(onEnvelope, onError);
    const payload = {
      id: "rpc-1",
      jsonrpc: "2.0",
      result: {
        events: [{ body: { text: "x".repeat(8 * 1024 * 1024) } }],
      },
    };
    ws.onmessage?.({ data: JSON.stringify(payload) });
    expect(onError).not.toHaveBeenCalled();
    expect(onEnvelope).toHaveBeenCalledTimes(1);
    expect(onEnvelope.mock.calls[0]?.[0]).toMatchObject({
      id: "rpc-1",
      result: { events: [{ body: { text: "x".repeat(8 * 1024 * 1024) } }] },
    });
  });

  it("drops a fragment that never closes once it passes the cap", () => {
    const onEnvelope = vi.fn();
    const onError = vi.fn();
    const ws = connectedClient(onEnvelope, onError);
    ws.onmessage?.({ data: "{" + "x".repeat(8 * 1024 * 1024) });
    expect(onEnvelope).not.toHaveBeenCalled();
    expect(onError).toHaveBeenCalledTimes(1);
    expect(String(onError.mock.calls[0]?.[0])).toContain(
      "WebSocket frame did not finish",
    );
  });

  it("does not toast a split workspace/changed frame", () => {
    const onEnvelope = vi.fn();
    const onError = vi.fn();
    const ws = connectedClient(onEnvelope, onError);
    const cut = workspaceChangedJson.indexOf('"paths"');
    expect(cut).toBeGreaterThan(0);
    ws.onmessage?.({ data: workspaceChangedJson.slice(0, cut) });
    expect(onError).not.toHaveBeenCalled();
    expect(onEnvelope).not.toHaveBeenCalled();
    ws.onmessage?.({ data: workspaceChangedJson.slice(cut) });
    expect(onError).not.toHaveBeenCalled();
    expect(onEnvelope).toHaveBeenCalledWith(workspaceChanged);
  });
});

describe("AgentWsClient liveness", () => {
  function clientWith(onError: (error: string) => void = () => {}) {
    return new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope: () => {},
      onError,
    });
  }

  it("keeps a socket that is still receiving frames", () => {
    const client = clientWith();
    const ws = openAndHello(client);
    vi.advanceTimersByTime(9_000);
    ws.onmessage?.({
      data: JSON.stringify({ jsonrpc: "2.0", method: "server/stats", params: {} }),
    });
    vi.advanceTimersByTime(9_000);
    client.ensureLive(true);
    expect(socketsCreated).toBe(1);
  });

  it("gives a silent open socket one grace window before reconnecting", () => {
    const client = clientWith();
    openAndHello(client);
    vi.advanceTimersByTime(10_001);
    client.ensureLive(false);
    expect(socketsCreated).toBe(1);
    vi.advanceTimersByTime(2_000);
    expect(socketsCreated).toBe(2);
    client.ensureLive(false);
    expect(socketsCreated).toBe(2);
  });

  it("keeps the socket when a frame arrives inside the grace window", () => {
    const client = clientWith();
    const ws = openAndHello(client);
    vi.advanceTimersByTime(10_001);
    client.ensureLive(true);
    expect(socketsCreated).toBe(1);
    // A frozen tab can thaw with its stats frame still queued.
    ws.onmessage?.({
      data: JSON.stringify({ jsonrpc: "2.0", method: "server/stats", params: {} }),
    });
    vi.advanceTimersByTime(2_000);
    expect(socketsCreated).toBe(1);
  });

  it("keeps one grace window across repeated nudges", () => {
    const client = clientWith();
    openAndHello(client);
    vi.advanceTimersByTime(10_001);
    client.ensureLive(true);
    client.ensureLive(false);
    expect(socketsCreated).toBe(1);
    vi.advanceTimersByTime(2_000);
    expect(socketsCreated).toBe(2);
  });

  it("actively probes a silent socket with server/ping and swallows the reply without reconnecting", () => {
    const onEnvelope = vi.fn();
    const onError = vi.fn();
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope,
      onError,
    });
    const ws = openAndHello(client);
    const sent: string[] = [];
    ws.send = (payload: string) => {
      sent.push(payload);
    };
    onEnvelope.mockClear();

    vi.advanceTimersByTime(10_001);
    client.ensureLive(false);
    expect(sent).toHaveLength(1);
    const probe = JSON.parse(sent[0]!) as { id: string; method: string };
    expect(probe.method).toBe("server/ping");

    // Server replies on the priority control lane within the grace window.
    ws.onmessage?.({
      data: JSON.stringify({
        jsonrpc: "2.0",
        id: probe.id,
        result: { ts_ms: 12345 },
      }),
    });
    vi.advanceTimersByTime(2_500);
    expect(socketsCreated).toBe(1);
    expect(onEnvelope).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
  });

  it("treats a legacy server/ping method-not-found reply as alive without toasting", () => {
    const onEnvelope = vi.fn();
    const onError = vi.fn();
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope,
      onError,
    });
    const ws = openAndHello(client);
    const sent: string[] = [];
    ws.send = (payload: string) => {
      sent.push(payload);
    };
    onEnvelope.mockClear();

    vi.advanceTimersByTime(10_001);
    client.ensureLive(false);
    const probe = JSON.parse(sent[0]!) as { id: string };
    ws.onmessage?.({
      data: JSON.stringify({
        jsonrpc: "2.0",
        id: probe.id,
        error: { code: -32601, message: "Method not found" },
      }),
    });
    vi.advanceTimersByTime(2_500);
    expect(socketsCreated).toBe(1);
    expect(onEnvelope).not.toHaveBeenCalled();
    expect(onError).not.toHaveBeenCalled();
  });

  it("retries when hello does not arrive, without an auth error", () => {
    const onError = vi.fn();
    const client = clientWith(onError);
    client.connect();
    const ws = (client as unknown as { ws: MockWebSocket }).ws;
    ws.readyState = MockWebSocket.OPEN;
    ws.onopen?.();
    vi.advanceTimersByTime(2_000);
    expect(onError).not.toHaveBeenCalled();
    expect(socketsCreated).toBe(1);
    vi.advanceTimersByTime(500);
    expect(socketsCreated).toBe(2);
  });

  it("stops when the upgrade fails and only focus retries", () => {
    const onError = vi.fn();
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      authToken: "tok",
      onEnvelope: () => {},
      onError,
    });
    client.connect();
    const ws = (client as unknown as { ws: MockWebSocket }).ws;
    ws.onerror?.();
    expect(onError).toHaveBeenCalledWith(
      "Authentication failed: token rejected by serve.",
    );
    vi.advanceTimersByTime(30_000);
    client.ensureLive(false);
    expect(socketsCreated).toBe(1);
    client.ensureLive(true);
    expect(socketsCreated).toBe(2);
  });

  it("skips a pending backoff when forced and waits it out otherwise", () => {
    const client = clientWith();
    const ws = openAndHello(client);
    ws.close();
    expect(socketsCreated).toBe(1);
    client.ensureLive(false);
    expect(socketsCreated).toBe(1);
    client.ensureLive(true);
    expect(socketsCreated).toBe(2);
  });

  it("keeps retrying a refused reconnect after a completed hello", () => {
    const onError = vi.fn();
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      authToken: "tok",
      onEnvelope: () => {},
      onError,
    });
    const ws = openAndHello(client);
    ws.close();
    vi.advanceTimersByTime(500);
    const retry = (client as unknown as { ws: MockWebSocket }).ws;
    retry.onerror?.();
    expect(onError).not.toHaveBeenCalled();
    vi.advanceTimersByTime(1_000);
    expect(socketsCreated).toBe(3);
  });

  it("does not revive a client torn down by disconnect", () => {
    const client = clientWith();
    openAndHello(client);
    client.disconnect();
    vi.advanceTimersByTime(30_000);
    client.ensureLive(true);
    expect(socketsCreated).toBe(1);
  });
});

describe("AgentWsClient pendingRpc reject on close/generation (W1)", () => {
  function startInFlight(client: AgentWsClient): Promise<unknown> {
    openAndHello(client);
    const pending = client.sendJsonRpc("agent/permission", {
      request_id: "req-1",
      session_id: "s1",
    });
    // Prevent unhandled rejection if close rejects before the test awaits.
    void pending.catch(() => {});
    return pending;
  }

  it("rejects in-flight RPC immediately on socket close (no 30s wait)", async () => {
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope: () => {},
      reconnect: false,
    });
    const pending = startInFlight(client);
    const ws = (client as unknown as { ws: MockWebSocket }).ws;
    ws.close();
    await expect(pending).rejects.toThrow(/WebSocket closed/);
  });

  it("rejects in-flight RPC on disconnect", async () => {
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope: () => {},
    });
    const pending = startInFlight(client);
    client.disconnect();
    await expect(pending).rejects.toThrow(/WebSocket closed/);
  });

  it("rejects in-flight RPC when connect() bumps generation", async () => {
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope: () => {},
      reconnect: false,
    });
    const pending = startInFlight(client);
    client.connect();
    await expect(pending).rejects.toThrow(/WebSocket closed/);
  });

  it("does not fire the 30s timeout after close already rejected", async () => {
    const client = new AgentWsClient({
      url: "ws://127.0.0.1:7483/ws",
      onEnvelope: () => {},
      reconnect: false,
    });
    openAndHello(client);
    const pending = client.sendJsonRpc("session/compact", { session_id: "s1" });
    void pending.catch(() => {});
    const ws = (client as unknown as { ws: MockWebSocket }).ws;
    ws.close();
    await expect(pending).rejects.toThrow(/WebSocket closed/);
    // Advancing past 30s must not produce a second rejection / unhandled error.
    await vi.advanceTimersByTimeAsync(31_000);
    await expect(pending).rejects.toThrow(/WebSocket closed/);
  });
});
