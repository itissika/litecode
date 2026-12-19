import { beforeEach, describe, expect, it, vi } from "vitest";

import type { BotInfo } from "../api/types";
import { EMPTY_BOT_BUCKET, getBotBucket, useBotStore } from "./botStore";
import { useConnectionStore } from "./connectionStore";
import { FALLBACK_WORKSPACE_BUCKET } from "./workspaceScope";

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
  useBotStore.setState({ byWorkspace: {} });
  useConnectionStore.setState({ state: "connected" } as never);
  vi.restoreAllMocks();
});

describe("botStore", () => {
  it("applies daemon roster in shared folder order and upserts lifecycle events", () => {
    useBotStore.getState().applyDaemonRoster([
      {
        workspace_id: FALLBACK_WORKSPACE_BUCKET,
        mounted: true,
        sessions: [],
        folders: [],
        bots: [bot("b", { sort_order: 2 }), bot("a", { sort_order: 1 })],
      },
    ]);
    expect(
      getBotBucket(useBotStore.getState()).bots.map((item) => item.id),
    ).toEqual(["a", "b"]);

    const created = bot("c", { name: "Created", sort_order: 3 });
    useBotStore.getState().applyBotEvent({ event: "created", bot: created });
    expect(
      getBotBucket(useBotStore.getState()).bots.map((item) => item.name),
    ).toContain("Created");

    useBotStore.getState().applyBotEvent({
      event: "updated",
      bot: { ...created, name: "Renamed" },
    });
    expect(
      getBotBucket(useBotStore.getState()).bots.find((item) => item.id === "c")
        ?.name,
    ).toBe("Renamed");

    useBotStore.getState().applyBotEvent({
      event: "deleted",
      bot_id: "c",
    });
    expect(
      getBotBucket(useBotStore.getState()).bots.find((item) => item.id === "c"),
    ).toBeUndefined();
  });

  it("sends update/delete/move RPCs and updates the directory", async () => {
    const existing = bot("b", { name: "Before" });
    useBotStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_BOT_BUCKET, bots: [existing] },
      },
    });
    const sendRpc = vi.fn(async (method: string, params: unknown) => {
      if (method === "bot/update") {
        const body = params as { name?: string; folder_id?: string };
        return { bot: { ...existing, ...body } };
      }
      if (method === "bot/delete") return { bot: existing };
      return {};
    });
    useConnectionStore.setState({ sendRpc } as never);

    const updated = await useBotStore
      .getState()
      .updateBot("b", { name: "After" });
    expect(updated?.name).toBe("After");
    expect(getBotBucket(useBotStore.getState()).bots[0]?.name).toBe("After");

    expect(await useBotStore.getState().moveBot("b", "f1")).toBe(true);
    expect(sendRpc).toHaveBeenCalledWith("bot/update", {
      id: "b",
      folder_id: "f1",
    });

    expect(await useBotStore.getState().deleteBot("b")).toBe(true);
    expect(getBotBucket(useBotStore.getState()).bots).toEqual([]);
  });
});
