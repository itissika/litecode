import { create } from "zustand";

import type { BotBody, BotChanged, BotInfo } from "../api/types";
import { useConnectionStore } from "./connectionStore";
import { useToastStore } from "./toastStore";
import { bucketId, readBucket, wireWorkspaceId } from "./workspaceScope";

export interface BotUpdateInput {
  name?: string;
  description?: string;
  body?: BotBody;
  folder_id?: string;
  clear_folder?: boolean;
  parent_bot_id?: string;
  clear_parent?: boolean;
  sort_order?: number;
}

export interface BotBucket {
  bots: BotInfo[];
  loading: boolean;
  error: string | null;
}

export const EMPTY_BOT_BUCKET: BotBucket = Object.freeze({
  bots: [],
  loading: false,
  error: null,
}) as BotBucket;

const generations = new Map<string, number>();

function generationOf(key: string): number {
  return generations.get(key) ?? 0;
}

function bumpGeneration(key: string): void {
  generations.set(key, generationOf(key) + 1);
}

export function resetBotStoreForTests(): void {
  generations.clear();
}

interface BotState {
  byWorkspace: Record<string, BotBucket>;
  listBots: (wsId?: string) => void;
  createBot: (
    name: string,
    description: string,
    body: BotBody,
    wsId?: string,
  ) => Promise<BotInfo | null>;
  updateBot: (
    id: string,
    update: BotUpdateInput,
    wsId?: string,
  ) => Promise<BotInfo | null>;
  deleteBot: (id: string, wsId?: string) => Promise<boolean>;
  moveBot: (id: string, folderId: string | null, wsId?: string) => Promise<boolean>;
  moveBotUnder: (id: string, parentBotId: string, wsId?: string) => Promise<boolean>;
  unparentBot: (id: string, wsId?: string) => Promise<boolean>;
  openBot: (id: string, wsId?: string) => Promise<string | null>;
  applyBotEvent: (event: BotChanged, wsId?: string) => void;
  clearWorkspace: (wsId: string) => void;
}

function sortBots(bots: BotInfo[]): BotInfo[] {
  return [...bots].sort(
    (left, right) =>
      (left.sort_order ?? 0) - (right.sort_order ?? 0) ||
      left.created_at - right.created_at ||
      left.name.localeCompare(right.name),
  );
}

function upsert(bots: BotInfo[], bot: BotInfo): BotInfo[] {
  return sortBots([...bots.filter((item) => item.id !== bot.id), bot]);
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sendBotRpc<T>(
  method: string,
  params: Record<string, unknown>,
  wsId?: string,
): Promise<T> {
  const conn = useConnectionStore.getState();
  const wireWs = wireWorkspaceId(wsId);
  return wireWs
    ? conn.sendRpc<T>(method, params, wireWs)
    : conn.sendRpc<T>(method, params);
}

export function getBotBucket(
  state: Pick<BotState, "byWorkspace">,
  wsId?: string | null,
): BotBucket {
  return readBucket(state.byWorkspace, wsId, EMPTY_BOT_BUCKET);
}

export const useBotStore = create<BotState>((set, get) => {
  function readScope(key: string): BotBucket {
    return get().byWorkspace[key] ?? EMPTY_BOT_BUCKET;
  }

  function writeScope(key: string, next: Partial<BotBucket>): BotBucket {
    const bucket = { ...readScope(key), ...next };
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [key]: bucket },
    }));
    return bucket;
  }

  return {
    byWorkspace: {},

    listBots: (wsId) => {
      const key = bucketId(wsId);
      if (readScope(key).loading) return;
      const generation = generationOf(key) + 1;
      generations.set(key, generation);
      writeScope(key, { loading: true });
      sendBotRpc<{ bots?: BotInfo[] }>("bot/list", {}, wsId)
        .then((result) => {
          if (generation !== generationOf(key)) return;
          writeScope(key, {
            bots: sortBots(result.bots ?? []),
            loading: false,
            error: null,
          });
        })
        .catch((error: unknown) => {
          if (generation !== generationOf(key)) return;
          writeScope(key, { loading: false, error: errorMessage(error) });
        });
    },

    createBot: async (name, description, body, wsId) => {
      const key = bucketId(wsId);
      try {
        const result = await sendBotRpc<{ bot: BotInfo }>(
          "bot/create",
          { name, description, body },
          wsId,
        );
        bumpGeneration(key);
        writeScope(key, {
          bots: upsert(readScope(key).bots, result.bot),
          loading: false,
          error: null,
        });
        return result.bot;
      } catch (error) {
        useToastStore.getState().showToast(errorMessage(error), "error");
        return null;
      }
    },

    updateBot: async (id, update, wsId) => {
      const key = bucketId(wsId);
      try {
        const result = await sendBotRpc<{ bot: BotInfo }>(
          "bot/update",
          { id, ...update },
          wsId,
        );
        bumpGeneration(key);
        writeScope(key, {
          bots: upsert(readScope(key).bots, result.bot),
          loading: false,
          error: null,
        });
        return result.bot;
      } catch (error) {
        useToastStore.getState().showToast(errorMessage(error), "error");
        return null;
      }
    },

    deleteBot: async (id, wsId) => {
      const key = bucketId(wsId);
      try {
        await sendBotRpc<{ bot: BotInfo }>("bot/delete", { id }, wsId);
        bumpGeneration(key);
        writeScope(key, {
          bots: readScope(key).bots.filter((bot) => bot.id !== id),
          loading: false,
          error: null,
        });
        return true;
      } catch (error) {
        useToastStore.getState().showToast(errorMessage(error), "error");
        return false;
      }
    },

    moveBot: async (id, folderId, wsId) => {
      const key = bucketId(wsId);
      const bot = readScope(key).bots.find((item) => item.id === id);
      if (!bot) return false;
      const updated = await get().updateBot(
        id,
        folderId ? { folder_id: folderId } : { clear_folder: true },
        wsId,
      );
      return updated !== null;
    },

    moveBotUnder: async (id, parentBotId, wsId) => {
      if (id === parentBotId) return false;
      const updated = await get().updateBot(
        id,
        { parent_bot_id: parentBotId },
        wsId,
      );
      return updated !== null;
    },

    unparentBot: async (id, wsId) => {
      const updated = await get().updateBot(id, { clear_parent: true }, wsId);
      return updated !== null;
    },

    openBot: async (id, wsId) => {
      const key = bucketId(wsId);
      try {
        const result = await sendBotRpc<{ session_id: string; bot: BotInfo }>(
          "bot/open",
          { id },
          wsId,
        );
        bumpGeneration(key);
        writeScope(key, {
          bots: upsert(readScope(key).bots, result.bot),
          loading: false,
        });
        return result.session_id;
      } catch (error) {
        useToastStore.getState().showToast(errorMessage(error), "error");
        return null;
      }
    },

    applyBotEvent: (event, wsId) => {
      const key = bucketId(wsId);
      if (event.event === "deleted") {
        if (!event.bot_id) return;
        writeScope(key, {
          bots: readScope(key).bots.filter((bot) => bot.id !== event.bot_id),
        });
        return;
      }
      if (!event.bot) return;
      writeScope(key, { bots: upsert(readScope(key).bots, event.bot) });
    },

    clearWorkspace: (wsId) => {
      if (!wsId) return;
      generations.delete(wsId);
      set((state) => {
        if (!(wsId in state.byWorkspace)) return state;
        const next = { ...state.byWorkspace };
        delete next[wsId];
        return { byWorkspace: next };
      });
    },
  };
});
