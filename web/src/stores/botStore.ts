import { create } from "zustand";

import type { BotBody, BotChanged, BotInfo } from "../api/types";
import { attachSiblingStores, useConnectionStore } from "./connectionStore";
import { useToastStore } from "./toastStore";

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

/** One workspace's bot directory. The top-level fields mirror the active one. */
export interface BotBucket {
  bots: BotInfo[];
  loading: boolean;
  error: string | null;
}

const EMPTY_BUCKET: BotBucket = { bots: [], loading: false, error: null };

/** Workspace whose directory the top-level fields hold (module scope). */
let activeWorkspaceId: string | null = null;

function bucketKey(wsId?: string | null): string | null {
  return wsId && wsId.length > 0 ? wsId : null;
}

function scopeKey(wsId?: string | null): string | null {
  return bucketKey(wsId) ?? activeWorkspaceId;
}

/** Invalidates in-flight directory reads per workspace. */
const generations = new Map<string, number>();

function generationOf(key: string | null): number {
  return generations.get(key ?? "") ?? 0;
}

function bumpGeneration(key: string | null): void {
  generations.set(key ?? "", generationOf(key) + 1);
}

/** Test hook: module guards are not part of the store. */
export function resetBotStoreForTests(): void {
  generations.clear();
  activeWorkspaceId = null;
}

interface BotState {
  bots: BotInfo[];
  botsLoading: boolean;
  botsError: string | null;
  /** Per-workspace directories: WS A's bots never render under WS B. */
  byWorkspace: Record<string, BotBucket>;
  /** Active workspace moved: expose its bucket through the top-level fields. */
  syncActiveWorkspace: (wsId: string | null) => void;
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
  deleteBot: (id: string) => Promise<boolean>;
  moveBot: (id: string, folderId: string | null) => Promise<boolean>;
  moveBotUnder: (id: string, parentBotId: string) => Promise<boolean>;
  unparentBot: (id: string) => Promise<boolean>;
  openBot: (id: string) => Promise<string | null>;
  applyBotEvent: (event: BotChanged, wsId?: string) => void;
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

export const useBotStore = create<BotState>((set, get) => {
  function readScope(key: string | null): BotBucket {
    if (!key) {
      const { bots, botsLoading, botsError } = get();
      return { bots, loading: botsLoading, error: botsError };
    }
    return get().byWorkspace[key] ?? EMPTY_BUCKET;
  }

  function writeScope(key: string | null, next: Partial<BotBucket>): BotBucket {
    const bucket = { ...readScope(key), ...next };
    const topLevel = { bots: bucket.bots, botsLoading: bucket.loading, botsError: bucket.error };
    if (!key) {
      set(topLevel);
      return bucket;
    }
    const mirror = key === activeWorkspaceId;
    set((state) => ({
      byWorkspace: { ...state.byWorkspace, [key]: bucket },
      ...(mirror ? topLevel : {}),
    }));
    return bucket;
  }

  return {
    bots: [],
    botsLoading: false,
    botsError: null,
    byWorkspace: {},

    syncActiveWorkspace: (wsId) => {
      activeWorkspaceId = bucketKey(wsId);
      const bucket = activeWorkspaceId
        ? (get().byWorkspace[activeWorkspaceId] ?? EMPTY_BUCKET)
        : EMPTY_BUCKET;
      set({
        bots: bucket.bots,
        botsLoading: bucket.loading,
        botsError: bucket.error,
      });
    },

    listBots: (wsId) => {
      // The session list and every open chat composer can ask for the directory.
      // One in-flight read is enough; the next mount re-checks after it settles.
      const key = scopeKey(wsId);
      if (readScope(key).loading) return;
      const generation = generationOf(key) + 1;
      generations.set(key ?? "", generation);
      writeScope(key, { loading: true });
      useConnectionStore
        .getState()
        .sendRpc<{ bots?: BotInfo[] }>("bot/list")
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
      const key = scopeKey(wsId);
      try {
        const result = await useConnectionStore
          .getState()
          .sendRpc<{ bot: BotInfo }>("bot/create", {
            name,
            description,
            body,
          });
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
      const key = scopeKey(wsId);
      try {
        const result = await useConnectionStore
          .getState()
          .sendRpc<{ bot: BotInfo }>("bot/update", { id, ...update });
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

    deleteBot: async (id) => {
      const key = scopeKey();
      try {
        await useConnectionStore
          .getState()
          .sendRpc<{ bot: BotInfo }>("bot/delete", { id });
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

    moveBot: async (id, folderId) => {
      const bot = get().bots.find((item) => item.id === id);
      if (!bot) return false;
      const updated = await get().updateBot(
        id,
        folderId ? { folder_id: folderId } : { clear_folder: true },
      );
      return updated !== null;
    },

    moveBotUnder: async (id, parentBotId) => {
      if (id === parentBotId) return false;
      const updated = await get().updateBot(id, { parent_bot_id: parentBotId });
      return updated !== null;
    },

    unparentBot: async (id) => {
      const updated = await get().updateBot(id, { clear_parent: true });
      return updated !== null;
    },

    openBot: async (id) => {
      const key = scopeKey();
      try {
        const result = await useConnectionStore
          .getState()
          .sendRpc<{ session_id: string; bot: BotInfo }>("bot/open", { id });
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
      const key = scopeKey(wsId);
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
  };
});

attachSiblingStores({ bot: useBotStore });
