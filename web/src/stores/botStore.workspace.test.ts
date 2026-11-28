import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { BotInfo } from "../api/types";
import { resetBotStoreForTests, useBotStore } from "./botStore";
import { useConnectionStore } from "./connectionStore";

function bot(id: string, patch: Partial<BotInfo> = {}): BotInfo {
  return {
    id,
    name: id,
    description: "",
    body: { system_prompt: "", tools: {}, allowed_subagents: [] },
    created_at: 1,
    session_id: `s-${id}`,
    position: { kind: "none" },
    sort_order: 1,
    ...patch,
  };
}

beforeEach(() => {
  resetBotStoreForTests();
  useBotStore.setState({
    bots: [],
    botsLoading: false,
    botsError: null,
    byWorkspace: {},
  });
  useBotStore.getState().syncActiveWorkspace(null);
  useConnectionStore.setState({ state: "connected" } as never);
  vi.restoreAllMocks();
});

afterEach(() => {
  resetBotStoreForTests();
});

describe("botStore workspace bucketing", () => {
  it("keeps each workspace's directory in its own bucket", async () => {
    useConnectionStore.setState({
      sendRpc: vi.fn(async () => ({ bots: [bot("a")] })),
    } as never);
    useBotStore.getState().syncActiveWorkspace("ws-a");
    useBotStore.getState().listBots();
    await vi.waitFor(() =>
      expect(useBotStore.getState().byWorkspace["ws-a"].bots).toHaveLength(1),
    );

    useConnectionStore.setState({
      sendRpc: vi.fn(async () => ({ bots: [bot("x"), bot("y")] })),
    } as never);
    useBotStore.getState().listBots("ws-b");
    await vi.waitFor(() =>
      expect(useBotStore.getState().byWorkspace["ws-b"].bots).toHaveLength(2),
    );

    // A's directory is untouched and B's silent write never hits the top level.
    expect(useBotStore.getState().byWorkspace["ws-a"].bots.map((b) => b.id)).toEqual(["a"]);
    expect(useBotStore.getState().bots.map((b) => b.id)).toEqual(["a"]);

    useBotStore.getState().syncActiveWorkspace("ws-b");
    expect(useBotStore.getState().bots.map((b) => b.id)).toEqual(["x", "y"]);
  });

  it("routes a sibling's bot event to its own bucket", () => {
    useBotStore.getState().syncActiveWorkspace("ws-a");
    useBotStore.getState().applyBotEvent({
      event: "created",
      bot: bot("a"),
    });

    useBotStore.getState().applyBotEvent(
      { event: "created", bot: bot("b") },
      "ws-b",
    );

    expect(useBotStore.getState().bots.map((b) => b.id)).toEqual(["a"]);
    expect(useBotStore.getState().byWorkspace["ws-b"].bots.map((b) => b.id)).toEqual([
      "b",
    ]);
  });

  it("opens a bot on the workspace that owns it (self repair)", async () => {
    const sendRpc = vi.fn(async () => ({ session_id: "s-1", bot: bot("a") }));
    useConnectionStore.setState({ sendRpc } as never);
    useBotStore.getState().syncActiveWorkspace("ws-a");

    const sessionId = await useBotStore.getState().openBot("a");

    expect(sessionId).toBe("s-1");
    expect(useBotStore.getState().byWorkspace["ws-a"].bots.map((b) => b.id)).toEqual([
      "a",
    ]);
  });
});
