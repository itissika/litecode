import { create } from "zustand";
import {
  isWellFormedBufferRow,
  itemFromRow,
  itemPlainText,
  optimisticUserSealText,
  sealMismatchError,
  userImageRefs,
} from "../api/adapter";
import { orderForDisplay, trimPartialHead } from "../lib/transcriptProjection";
import type {
  BufferItemNotification,
  BufferLoaded,
  HumanRow,
  Item,
  MessageSource,
  SubagentBindingState,
  SubagentBound,
  WireBufferEvent,
} from "../api/types";
import { debugTrace } from "../lib/debugTrace";
import { useConnectionStore } from "./connectionStore";
import { workspaceIdForSession } from "./sessionStore";
import { useToastStore } from "./toastStore";

const HISTORY_PAGE = 40;

interface PendingUser {
  clientId: string;
  item: Item;
}

/**
 * The queued batch as an in-flight bubble in the transcript area.
 *
 * Created from the queue mirror, kept after the server claims it (the queue
 * empties before the durable row lands) and sealed by the matching `item/user`
 * row — so the bubble becomes the real message instead of blinking out. It is
 * never a log row: no seq, no revert anchor, and it disappears on its own if
 * the batch never becomes durable (snapshot re-sync, recall).
 */
export interface PendingQueueBubble {
  texts: string[];
  /** Exactly what the server merges into one user row (`join("\n\n")`). */
  joined: string;
  /** Image refs concatenated in queue order. */
  images: string[];
  /** Bot senders across the batch, once each. Non-empty: bot-attributed. */
  sources: MessageSource[];
}

interface MessageSlice {
  /** Seq → row. Sorted projection is `messages`. */
  bySeq: Map<number, HumanRow>;
  messages: HumanRow[];
  /** Optimistic composer row; not a seq key. At most one. */
  pendingUser: PendingUser | null;
  /** In-flight bubble for the queued batch. At most one. */
  pendingQueue: PendingQueueBubble | null;
  /**
   * Seq of the durable row that took over from `pendingQueue`, set in the same
   * update that drops the bubble: the settle animation needs the row's identity
   * (a seq, not the batch text) so it can fire wherever the row landed and be
   * cleared once it has played.
   */
  landedQueueSeq: number | null;
  /**
   * `messages` plus pending user row. Stable until the next slice patch —
   * zustand selectors must not allocate this on each snapshot.
   */
  display: HumanRow[];
  /** Loaded window `[fromSeq, toSeq)`. */
  fromSeq: number;
  toSeq: number;
  loadingHistory: boolean;
  /** True after the first buffer/load for this session (including empty). */
  hydrated: boolean;
  shapeError: string | null;
  subagentBindings: Record<string, string>;
  /** WP-086 tombstones (call_id → state). Missing entry = not deleted. */
  subagentBindingStates?: Record<string, SubagentBindingState>;
  blockLogGrowth: boolean;
  turnEndNotice: TurnEndNotice | null;
}

export interface TurnEndNotice {
  kind: "error";
  message: string;
}

const EMPTY_DISPLAY: HumanRow[] = [];

export const EMPTY_SLICE: MessageSlice = {
  bySeq: new Map(),
  messages: EMPTY_DISPLAY,
  pendingUser: null,
  pendingQueue: null,
  landedQueueSeq: null,
  display: EMPTY_DISPLAY,
  fromSeq: 0,
  toSeq: 0,
  loadingHistory: false,
  hydrated: false,
  shapeError: null,
  subagentBindings: {},
  subagentBindingStates: {},
  blockLogGrowth: false,
  turnEndNotice: null,
};

export function emptySlice(): MessageSlice {
  return {
    ...EMPTY_SLICE,
    bySeq: new Map(),
    messages: EMPTY_DISPLAY,
    display: EMPTY_DISPLAY,
    subagentBindings: {},
    subagentBindingStates: {},
  };
}

function withDisplay(slice: MessageSlice): MessageSlice {
  // A history window often opens mid-turn. Drop that fragment from the view the
  // list renders so the first bubble's key stays stable when the previous page
  // arrives. The full rows stay on `messages`.
  // A checkpoint is drawn where its cut froze, not where its row landed, so the
  // rows the turn wrote while the summary ran stay below the mark.
  const visible = orderForDisplay(trimPartialHead(slice.messages, slice.fromSeq));
  if (!slice.pendingUser) {
    if (visible === slice.display) return slice;
    return { ...slice, display: visible };
  }
  return {
    ...slice,
    display: [
      ...visible,
      {
        // The composer bubble is not a log row, so it carries no lifecycle of its
        // own: the user's own text is never "in progress".
        seq: -1,
        kind: "item/user",
        state: "final",
        body: slice.pendingUser.item,
      },
    ],
  };
}

export function displayMessages(slice: MessageSlice | undefined): HumanRow[] {
  if (!slice) return EMPTY_DISPLAY;
  return slice.display;
}

function getSlice(
  byId: Map<string, MessageSlice>,
  sessionId: string,
): MessageSlice {
  let slice = byId.get(sessionId);
  if (!slice) {
    slice = emptySlice();
    byId.set(sessionId, slice);
  }
  return slice;
}

function sortedMessages(bySeq: Map<number, HumanRow>): HumanRow[] {
  return [...bySeq.values()].sort((a, b) => a.seq - b.seq);
}

function sameImageRefs(pending: Item, landed: Item | null): boolean {
  return userImageRefs(pending).join("\n") === (landed ? userImageRefs(landed).join("\n") : "");
}

function sameImageList(images: string[], landed: Item | null): boolean {
  return images.join("\n") === (landed ? userImageRefs(landed).join("\n") : "");
}

/** One queued entry: a bare string, or text with its images and bot senders. */
type QueueEntry = {
  text: string;
  images?: string[];
  sources?: MessageSource[];
};

function queueEntries(batch: Array<string | QueueEntry>): {
  texts: string[];
  images: string[];
  sources: MessageSource[];
} {
  const texts: string[] = [];
  const images: string[] = [];
  const sources: MessageSource[] = [];
  for (const entry of batch) {
    if (typeof entry === "string") {
      texts.push(entry);
    } else {
      texts.push(entry.text);
      images.push(...(entry.images ?? []));
      for (const source of entry.sources ?? []) {
        if (!sources.some((seen) => seen.id === source.id)) {
          sources.push(source);
        }
      }
    }
  }
  return { texts, images, sources };
}

function malformedSeq(ev: unknown): number | undefined {
  if (ev === null || typeof ev !== "object") return undefined;
  const seq = (ev as { seq?: unknown }).seq;
  return typeof seq === "number" && Number.isFinite(seq) && seq >= 0
    ? seq
    : undefined;
}

function upsertEvents(
  slice: MessageSlice,
  events: WireBufferEvent[],
): MessageSlice {
  const bySeq = new Map(slice.bySeq);
  let pendingUser = slice.pendingUser;
  let pendingQueue = slice.pendingQueue;
  let landedQueueSeq = slice.landedQueueSeq;
  let shapeError = slice.shapeError;
  const empty = slice.bySeq.size === 0;

  for (const ev of events) {
    if (!isWellFormedBufferRow(ev)) {
      const seq = malformedSeq(ev);
      const prev = seq != null ? bySeq.get(seq) : undefined;
      if (prev && isWellFormedBufferRow(prev)) {
        shapeError = "buffer/item rejected: missing kind/body";
        useToastStore.getState().showToast(shapeError, "error");
      }
      continue;
    }
    if (slice.blockLogGrowth && ev.seq >= slice.toSeq) continue;
    const nextRow: HumanRow = { ...ev };
    const nextItem = itemFromRow(nextRow);
    const prev = bySeq.get(ev.seq);
    const prevItem = prev && itemFromRow(prev);
    if (prev && prevItem && nextItem) {
      const mismatch = sealMismatchError(prevItem, nextItem);
      if (mismatch) {
        shapeError = mismatch;
        useToastStore.getState().showToast(mismatch, "error");
      }
    }
    bySeq.set(ev.seq, nextRow);
    // `item/user` seals the composer bubble; `plan/execute` lands in its place
    // (same user Item text) and must seal it too, or the row double-renders.
    if (pendingUser) {
      const sealText = optimisticUserSealText(nextRow);
      if (
        sealText !== null &&
        sealText === itemPlainText(pendingUser.item) &&
        sameImageRefs(pendingUser.item, nextItem ?? null)
      ) {
        pendingUser = null;
      }
    }
    // The queued batch seals the same way the composer row does: the durable
    // row is the message, so the in-flight bubble hands over to it.
    if (pendingQueue) {
      const sealText = optimisticUserSealText(nextRow);
      if (
        sealText !== null &&
        sealText === pendingQueue.joined &&
        sameImageList(pendingQueue.images, nextItem ?? null)
      ) {
        pendingQueue = null;
        landedQueueSeq = nextRow.seq;
      }
    }
  }

  const messages = sortedMessages(bySeq);
  let fromSeq = slice.fromSeq;
  let toSeq = slice.toSeq;
  const seqs = events
    .filter(isWellFormedBufferRow)
    .map((e) => e.seq)
    .filter((s) => Number.isFinite(s) && s >= 0);
  if (seqs.length > 0) {
    fromSeq = empty
      ? Math.min(...seqs)
      : Math.min(slice.fromSeq, Math.min(...seqs));
    toSeq = Math.max(slice.toSeq, Math.max(...seqs) + 1);
  }
  return {
    ...slice,
    bySeq,
    messages,
    pendingUser,
    pendingQueue,
    landedQueueSeq,
    fromSeq,
    toSeq,
    shapeError,
  };
}

interface MessageState {
  bySession: Map<string, MessageSlice>;
}

interface MessageStore extends MessageState {
  onBufferLoaded: (sessionId: string, loaded: BufferLoaded) => void;
  onBufferItem: (sessionId: string, bi: BufferItemNotification) => void;
  onBufferReverted: (
    sessionId: string,
    rev: { session_id: string; last_seq: number; next_seq: number },
  ) => void;
  onSubagentBound: (sessionId: string, bound: SubagentBound) => void;
  /** WP-086: merge snapshot `subagent_binding_states` (absent → no-op). */
  applySubagentBindingStates: (
    sessionId: string,
    states: Record<string, SubagentBindingState> | undefined,
  ) => void;
  allowLogGrowth: (sessionId: string) => void;

  setTurnEndNotice: (sessionId: string, notice: TurnEndNotice | null) => void;

  pushPendingUser: (sessionId: string, pending: PendingUser) => void;
  discardOptimisticUserMessage: (sessionId: string, clientId: string) => void;
  /**
   * Mirror the queued batch as the in-flight bubble. `null`/empty clears it;
   * non-empty (re)sets it. Callers own the semantics: a live empty list means
   * "claimed, row en route" and must NOT clear, while a snapshot or a recall
   * must.
   */
  setPendingQueue: (
    sessionId: string,
    batch: Array<string | QueueEntry> | null,
  ) => void;
  /** Called when the settle animation has played (and only then). */
  clearLandedQueueSeq: (sessionId: string) => void;
  loadRange: (
    sessionId: string,
    fromSeq: number,
    toSeq: number,
  ) => Promise<void>;
  loadMoreHistory: (sessionId: string) => void;
  trimHead: (sessionId: string, minSeq: number) => void;
  ensureSeqLoaded: (
    sessionId: string,
    seq: number,
    isCurrent?: () => boolean,
  ) => Promise<boolean>;
  revertToUserAnchor: (sessionId: string, seq: number) => void;
  revertFiles: (sessionId: string, seq: number) => void;
  reset: (sessionId: string) => void;
}

function reportShapeError(
  patch: (sessionId: string, update: Partial<MessageSlice>) => void,
  sessionId: string,
  message: string,
): void {
  patch(sessionId, { shapeError: message });
  useToastStore.getState().showToast(message, "error");
}

function sendSessionRpc<T = unknown>(
  sessionId: string,
  method: string,
  params: Record<string, unknown>,
): Promise<T> {
  const conn = useConnectionStore.getState();
  const wsId = workspaceIdForSession(sessionId);
  return wsId !== undefined
    ? conn.sendRpc<T>(method, params, wsId)
    : conn.sendRpc<T>(method, params);
}

export const useMessageStore = create<MessageStore>((set, get) => {
  function patch(sessionId: string, update: Partial<MessageSlice>): void {
    const state = get();
    const bySession = new Map(state.bySession);
    const slice = withDisplay({ ...getSlice(bySession, sessionId), ...update });
    bySession.set(sessionId, slice);
    set({ bySession });
  }

  return {
    bySession: new Map(),

    onBufferLoaded: (sessionId, loaded) => {
      if (!Array.isArray(loaded.events)) {
        reportShapeError(
          patch,
          sessionId,
          "buffer/load rejected: missing events",
        );
        patch(sessionId, { loadingHistory: false });
        return;
      }
      const missingSeq = loaded.events.some((e) => !Number.isFinite(e.seq));
      if (missingSeq) {
        reportShapeError(
          patch,
          sessionId,
          "buffer/load rejected: event missing seq",
        );
        patch(sessionId, { loadingHistory: false });
        return;
      }
      const state = get();
      const slice = getSlice(state.bySession, sessionId);
      const next = upsertEvents(slice, loaded.events);
      // A tail append (the gap catch-up) starts at/after the current window
      // end. Keep the existing window start: the older rows are still held.
      const tailAppend = slice.toSeq > 0 && loaded.from_seq >= slice.toSeq;
      next.fromSeq = tailAppend ? slice.fromSeq : loaded.from_seq;
      next.toSeq = Math.max(next.toSeq, loaded.to_seq);
      next.loadingHistory = false;
      next.hydrated = true;
      next.subagentBindings = {
        ...slice.subagentBindings,
        ...(loaded.subagent_bindings ?? {}),
      };
      if (loaded.subagent_binding_states) {
        next.subagentBindingStates = {
          ...(slice.subagentBindingStates ?? {}),
          ...loaded.subagent_binding_states,
        };
      }
      debugTrace("buffer", "load", {
        sessionId,
        fromSeq: loaded.from_seq,
        toSeq: loaded.to_seq,
        events: loaded.events.length,
        rows: next.messages.length,
      });
      const bySession = new Map(state.bySession);
      bySession.set(sessionId, withDisplay(next));
      set({ bySession });
    },

    onSubagentBound: (sessionId, bound) => {
      const slice = getSlice(get().bySession, sessionId);
      patch(sessionId, {
        subagentBindings: {
          ...slice.subagentBindings,
          [bound.call_id]: bound.child_session_id,
        },
      });
    },

    applySubagentBindingStates: (sessionId, states) => {
      if (!states) return;
      const slice = getSlice(get().bySession, sessionId);
      patch(sessionId, {
        subagentBindingStates: { ...(slice.subagentBindingStates ?? {}), ...states },
      });
    },

    allowLogGrowth: (sessionId) => {
      patch(sessionId, { blockLogGrowth: false, turnEndNotice: null });
    },

    onBufferItem: (sessionId, bi) => {
      if (!isWellFormedBufferRow(bi)) {
        const state = get();
        const slice = getSlice(state.bySession, sessionId);
        const next = upsertEvents(slice, [bi as WireBufferEvent]);
        const bySession = new Map(state.bySession);
        bySession.set(sessionId, withDisplay(next));
        set({ bySession });
        return;
      }
      if (bi.kind === "item/tool_call" && bi.child_session_id) {
        const bufferItem = bi.body;
        const callId =
          bufferItem.type === "function_call" &&
          "call_id" in bufferItem &&
          typeof bufferItem.call_id === "string"
            ? bufferItem.call_id
            : undefined;
        if (callId) {
          const slice = getSlice(get().bySession, sessionId);
          patch(sessionId, {
            subagentBindings: {
              ...slice.subagentBindings,
              [callId]: bi.child_session_id,
            },
          });
        }
      }
      const state = get();
      const slice = getSlice(state.bySession, sessionId);
      const next = upsertEvents(slice, [bi]);
      debugTrace("buffer", "item.sealed", {
        sessionId,
        seq: bi.seq,
        kind: bi.kind,
        rows: next.messages.length,
      });
      const bySession = new Map(state.bySession);
      bySession.set(sessionId, withDisplay(next));
      set({ bySession });
    },

    setTurnEndNotice: (sessionId, notice) => {
      patch(sessionId, { turnEndNotice: notice });
      if (notice) {
        useToastStore.getState().showToast(notice.message, "error", 8000);
      }
    },

    pushPendingUser: (sessionId, pending) => {
      const slice = getSlice(get().bySession, sessionId);
      patch(sessionId, { pendingUser: slice.pendingUser ?? pending });
    },

    discardOptimisticUserMessage: (sessionId, clientId) => {
      const slice = getSlice(get().bySession, sessionId);
      if (slice.pendingUser?.clientId !== clientId) return;
      patch(sessionId, { pendingUser: null });
    },

    setPendingQueue: (sessionId, batch) => {
      const slice = getSlice(get().bySession, sessionId);
      if (batch === null || batch.length === 0) {
        if (slice.pendingQueue === null) return;
        patch(sessionId, { pendingQueue: null });
        return;
      }
      const { texts, images, sources } = queueEntries(batch);
      const joined = texts.join("\n\n");
      const sourceIds = (list: readonly MessageSource[]) =>
        list.map((source) => source.id).join("\n");
      if (
        slice.pendingQueue?.joined === joined &&
        slice.pendingQueue.images.join("\n") === images.join("\n") &&
        sourceIds(slice.pendingQueue.sources) === sourceIds(sources)
      ) {
        return;
      }
      // A new batch is a new arrival: whatever settled before is stale.
      patch(sessionId, {
        pendingQueue: { texts, joined, images, sources },
        landedQueueSeq: null,
      });
    },

    clearLandedQueueSeq: (sessionId) => {
      const slice = getSlice(get().bySession, sessionId);
      if (slice.landedQueueSeq === null) return;
      patch(sessionId, { landedQueueSeq: null });
    },

    onBufferReverted: (sessionId, rev) => {
      const slice = getSlice(get().bySession, sessionId);
      const bySeq = new Map<number, HumanRow>();
      // `last_seq` is the surviving tail; `next_seq` is the allocator high-water
      // and does not move back, so after a revert it can sit well above the
      // tail. Keeping `seq < next_seq` would leave the deleted rows in the UI.
      for (const [seq, row] of slice.bySeq) {
        if (seq <= rev.last_seq) {
          bySeq.set(seq, row);
        }
      }
      const messages = sortedMessages(bySeq);
      debugTrace("buffer", "reverted", {
        sessionId,
        nextSeq: rev.next_seq,
        dropped: slice.messages.length - messages.length,
      });
      patch(sessionId, {
        bySeq,
        messages,
        pendingUser: null,
        // A revert voids the hand-over: the bubble can no longer seal (its row
        // is gone) and the settle it was waiting for is meaningless.
        pendingQueue: null,
        landedQueueSeq: null,
        fromSeq: Math.min(slice.fromSeq, rev.next_seq),
        toSeq: rev.next_seq,
        shapeError: null,
        blockLogGrowth: true,
        turnEndNotice: null,
      });
    },

    loadRange: async (sessionId, fromSeq, toSeq) => {
      const loaded = await sendSessionRpc<BufferLoaded>(
        sessionId,
        "buffer/load",
        {
          from_seq: fromSeq,
          to_seq: toSeq,
          session_id: sessionId,
        },
      );
      get().onBufferLoaded(sessionId, loaded);
    },

    loadMoreHistory: (sessionId) => {
      const slice = getSlice(get().bySession, sessionId);
      if (slice.fromSeq <= 0) return;
      const toSeq = slice.fromSeq;
      const fromSeq = Math.max(0, toSeq - HISTORY_PAGE);
      if (fromSeq >= toSeq) return;
      patch(sessionId, { loadingHistory: true });
      sendSessionRpc<BufferLoaded>(
        sessionId,
        "buffer/load",
        {
          from_seq: fromSeq,
          to_seq: toSeq,
          session_id: sessionId,
        },
      )
        .then((loaded) => {
          get().onBufferLoaded(sessionId, loaded);
        })
        .catch(() => {
          patch(sessionId, { loadingHistory: false });
        });
    },

    trimHead: (sessionId, minSeq) => {
      const state = get();
      const slice = state.bySession.get(sessionId);
      if (!slice || slice.loadingHistory) return;
      if (!Number.isFinite(minSeq) || minSeq <= slice.fromSeq || minSeq >= slice.toSeq) return;
      const bySeq = new Map<number, HumanRow>();
      let dropped = 0;
      for (const [seq, row] of slice.bySeq) {
        if (seq >= minSeq) bySeq.set(seq, row);
        else dropped += 1;
      }
      if (dropped === 0) return;
      const messages = sortedMessages(bySeq);
      debugTrace("buffer", "trimHead", {
        sessionId,
        fromSeq: minSeq,
        dropped,
        rows: messages.length,
      });
      const bySession = new Map(state.bySession);
      bySession.set(
        sessionId,
        withDisplay({ ...slice, bySeq, messages, fromSeq: minSeq }),
      );
      set({ bySession });
    },

    ensureSeqLoaded: async (sessionId, seq, isCurrent = () => true) => {
      while (isCurrent()) {
        const slice = get().bySession.get(sessionId) ?? emptySlice();
        if (!slice.hydrated) return false;
        // Visible, not merely loaded: a seq in the trimmed partial head is in
        // `bySeq` but not on screen, and paging is what makes it renderable.
        if (slice.display.some((row) => row.seq === seq)) return true;
        if (slice.fromSeq <= 0) return false;
        if (seq >= slice.toSeq) return false;
        const toSeq = slice.fromSeq;
        const fromSeq = Math.max(0, toSeq - HISTORY_PAGE);
        if (fromSeq >= toSeq) return false;
        await get().loadRange(sessionId, fromSeq, toSeq);
      }
      return false;
    },

    revertToUserAnchor: (sessionId, seq) => {
      sendSessionRpc(
        sessionId,
        "session/revert-to-user-anchor",
        { seq, session_id: sessionId },
      )
        .catch((err) => {
          useToastStore
            .getState()
            .showToast(
              err instanceof Error ? err.message : "Revert failed",
              "error",
            );
        });
    },

    revertFiles: (sessionId, seq) => {
      sendSessionRpc(
        sessionId,
        "session/revert-files",
        { seq, session_id: sessionId },
      )
        .catch((err) => {
          useToastStore
            .getState()
            .showToast(
              err instanceof Error ? err.message : "Revert failed",
              "error",
            );
        });
    },

    reset: (sessionId) => {
      const bySession = new Map(get().bySession);
      bySession.set(sessionId, emptySlice());
      set({ bySession });
    },
  };
});

