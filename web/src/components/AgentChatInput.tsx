import { type FormEvent, useEffect, useMemo, useRef, useState } from "react";
import { LayoutGroup, motion, useReducedMotion } from "motion/react";
import { Robot } from "@phosphor-icons/react";

import type { ContextMode, ThinkingTier } from "../api/types";
import {
  type MediaKind,
  currentMediaPolicy,
  fetchMediaPolicy,
  parseMediaRef,
  uploadMedia,
  validateFileAgainstPolicy,
  clipboardMediaFiles,
} from "../api/media";


import {
  DRAFT_TOO_LONG,
  MESSAGE_TOO_LONG,
  draftTooLong,
  messageTooLong,
} from "../lib/composerLimits";
import { paintDragCursor, viewOf } from "../lib/domView";
import {
  mentionNodesSignature,
  parseMentionCandidates,
} from "../lib/knowledge/flowProjection";
import { useBotForSession, useSessionBotIdentity } from "../lib/botIdentity";
import { useConnectionStore } from "../stores/connectionStore";
import {
  getKnowledgeBucket,
  useKnowledgeStore,
} from "../stores/knowledgeStore";
import { findSessionById, useSessionStore } from "../stores/sessionStore";
import { sessionBusy } from "../lib/subagentUi";
import {
  noteComposerFocus,
  registerComposer,
  subscribeComposerAppend,
} from "../stores/composerDraft";
import { useToastStore } from "../stores/toastStore";
import { useTurnStore } from "../stores/turnStore";
import { MentionEditor, type MentionEditorHandle } from "./mention/MentionEditor";
import { ContextUsageRing } from "./ContextUsageRing";
import {
  Dropdown,
  dropdownItemClass,
  dropdownItemActiveClass,
} from "./ui/Dropdown";
import { AcpOptionControls, EngineSwitcher } from "./AcpEngineControls";
import { ModelSwitcher } from "./ModelSwitcher";
import { NotificationBell } from "./NotificationBell";
import { ShapeBlur } from "./ShapeBlur";
import { ImageThumb } from "./ImageThumb";
import { composerCardClass, actionButtonGlass } from "./composerCard";
import { AgentTypeIcon, agentColor } from "./agentIdentity";
import { BotDialog } from "./BotDialog";
import i18n from "../i18n";

const EMPTY_ACP_OPTIONS: import("../api/acp").AcpConfigOption[] = [];

const CTRL_H = "h-7";
const CTRL_TEXT = "text-[11px]";
const PRESS =
  "transition-transform duration-100 hover:brightness-110 active:scale-90 active:brightness-90 disabled:pointer-events-none disabled:opacity-40 disabled:active:scale-100";
const DISABLED_CTRL = "disabled:cursor-not-allowed";
const CTRL_BASE = `${CTRL_H} ${CTRL_TEXT} ${PRESS} ${DISABLED_CTRL} box-border flex items-center rounded-md border border-transparent px-2 leading-none text-(--_dk-text-muted) hover:text-(--_dk-ix-fg-hover)`;
const CTRL_BTN = `${CTRL_BASE} hover:bg-(--_dk-ix-bg-hover)`;

interface ComposerImage {
  id: string;
  phase: "uploading" | "ready";
  kind: MediaKind;
  ref?: string;
  previewUrl: string;
  filename?: string;
}

function revokeImages(images: ComposerImage[]) {
  for (const image of images) {
    if (image.previewUrl) URL.revokeObjectURL(image.previewUrl);
  }
}

function modalityDisplayLabel(kind: MediaKind): string {
  switch (kind) {
    case "image":
      return "images";
    case "pdf":
      return "PDF";
    case "video":
      return "video";
    case "audio":
      return "audio";
  }
}

function unsupportedModalityMessage(kinds: readonly MediaKind[]): string {
  const unique = Array.from(new Set(kinds));
  if (unique.length === 0) return "Switch to a model that supports this attachment";
  const labels = unique.map(modalityDisplayLabel).join(" / ");
  return `Switch to a model that supports ${labels}`;
}

/** Empty-composer hint. Blocked states win; a live turn (including auto
 *  compaction) stays on the queue hint. Manual compaction is idle + blocked. */
export function composerPlaceholder(input: {
  connected: boolean;
  hasModel: boolean;
  manualCompacting: boolean;
  queuing: boolean;
}): string {
  if (!input.connected) return "Reconnecting…";
  if (!input.hasModel) return "Add a model in Settings";
  if (input.manualCompacting) return "Compacting context…";
  if (input.queuing) return "Queue a follow-up…";
  return "@ file / knowledge · # symbol · / skill";
}

export function AgentPicker({
  sessionId,
  agents,
  activeId,
  pendingId,
  disabled,
  onChange,
}: {
  /** Bot sessions are identified by their bound session, never by an agent id. */
  sessionId: string;
  agents: { id: string }[];
  activeId: string;
  pendingId: string | null;
  disabled: boolean;
  onChange: (id: string) => void;
}) {
  const connected = useConnectionStore((s) => s.state === "connected");
  const directoryBot = useBotForSession(sessionId);
  const currentBot = useSessionBotIdentity(sessionId);
  const currentId = pendingId ?? activeId;
  const [editingBot, setEditingBot] = useState(false);

  if (currentBot) {
    // Editing a bot identity is safe during a turn; only a missing bot record
    // or a dead connection should block the editor.
    return (
      <>
        <button
          type="button"
          disabled={!connected}
          onClick={() => setEditingBot(true)}
          className={`${CTRL_BTN} min-w-[32px] max-w-[150px] shrink justify-start gap-1`}
          title={i18n.t("bot.edit")}
          aria-haspopup="dialog"
        >
          <span className="shrink-0">
            <Robot
              size={12}
              className="text-(--_dk-text-secondary)"
              aria-hidden
            />
          </span>
          <span className="min-w-0 truncate">
            {currentBot?.name ?? i18n.t("bot.title")}
          </span>
        </button>
        {directoryBot && editingBot ? (
          <BotDialog
            mode={{ kind: "edit", bot: directoryBot }}
            onClose={() => setEditingBot(false)}
          />
        ) : null}
      </>
    );
  }

  if (agents.length === 0) return null;
  const color = agentColor(currentId);

  return (
    <Dropdown
      direction="up"
      variant="select"
      className="min-w-[32px] max-w-[150px] shrink"
      panelClassName="rounded-md"
      trigger={({ open, toggle }) => (
        <button
          type="button"
          disabled={disabled}
          onClick={toggle}
          className={`${CTRL_BTN} w-full min-w-0 justify-center gap-1 ${
            open ? "bg-(--_dk-ix-bg-hover)" : ""
          }`}
          title={currentId}
        >
          <span className="shrink-0">
            <AgentTypeIcon role="primary" color={color} />
          </span>
          <span className="min-w-0 truncate">{currentId}</span>
        </button>
      )}
    >
      {agents.map((a) => {
        const c = agentColor(a.id);
        const isActive = a.id === currentId;
        return (
          <button
            key={a.id}
            type="button"
            onClick={() => onChange(a.id)}
            className={`${dropdownItemClass} ${PRESS} flex items-center gap-1.5 ${isActive ? dropdownItemActiveClass : ""}`}
          >
            <AgentTypeIcon role="primary" color={c} />
            {a.id}
          </button>
        );
      })}
    </Dropdown>
  );
}

export function ThinkSlider({
  sessionId,
  value,
  disabled,
  onChange,
}: {
  sessionId: string;
  value: ThinkingTier;
  disabled: boolean;
  onChange: (v: ThinkingTier) => void;
}) {
  const reduceMotion = useReducedMotion();
  const segments: { label: string; tier: ThinkingTier }[] = [
    { label: "Low", tier: "low" },
    { label: "Med", tier: "medium" },
    { label: "High", tier: "high" },
  ];
  return (
    <LayoutGroup id={`think-${sessionId}`}>
      <div className="flex w-[124px] shrink-0 justify-between">
        {segments.map(({ label, tier }) => {
          const selected = value === tier;
          return (
            <button
              key={tier}
              type="button"
              disabled={disabled}
              onClick={() => onChange(tier)}
              className={`group ${CTRL_BASE} relative min-w-[1ch] max-w-16 ${
                selected
                  ? "text-(--_dk-accent-hover) hover:text-(--_dk-accent-hover)"
                  : ""
              }`}
            >
              {selected ? (
                <motion.span
                  layoutId={`think-pill-${sessionId}`}
                  className="absolute inset-0 rounded-md bg-(--_dk-accent-halo)"
                  transition={
                    reduceMotion
                      ? { duration: 0 }
                      : { type: "spring", stiffness: 420, damping: 34 }
                  }
                />
              ) : (
                <span className="pointer-events-none absolute inset-0 rounded-md border border-transparent group-hover:border-(--_dk-line)" />
              )}
              <span className="relative z-10 min-w-0 truncate">{label}</span>
            </button>
          );
        })}
      </div>
    </LayoutGroup>
  );
}

export function ContextModeToggle({
  mode,
  disabled,
  onChange,
}: {
  mode: ContextMode;
  disabled: boolean;
  onChange: (mode: ContextMode) => void;
}) {
  const isMax = mode === "max";
  return (
    <button
      type="button"
      disabled={disabled}
      onClick={() => onChange(isMax ? "standard" : "max")}
      className={`${CTRL_BASE} relative min-w-[1ch] max-w-24 shrink-0 justify-center ${
        isMax
          ? "text-(--_dk-accent-hover) hover:text-(--_dk-accent-hover)"
          : "hover:bg-(--_dk-ix-bg-hover)"
      }`}
      title={isMax ? "Context: Max (1M)" : "Context: Default"}
    >
      {isMax ? (
        <span className="absolute inset-0 rounded-md bg-(--_dk-accent-halo)" />
      ) : null}
      <span className="relative z-10 min-w-0 truncate">
        {isMax ? "Max" : "Default"}
      </span>
    </button>
  );
}

export function AgentChatInput({
  sessionId,
  variant = "primary",
}: {
  sessionId: string;
  /** `subagent`: the child-session variant. Model / thinking tier / context
   *  mode and the usage ring stay — those are the session-row writes a child
   *  accepts — while every human-composition surface (agent picker, textarea,
   *  send/cancel, notification bell) is absent: a child never takes a user
   *  message, and its agent identity is fixed by its profile. */
  variant?: "primary" | "subagent";
}) {
  const subagentView = variant === "subagent";
  const connection = useConnectionStore((s) => s.state);
  const runState = useTurnStore(
    (s) => s.byId.get(sessionId)?.runState ?? "idle",
  );
  // Standalone only: an automatic branch inside a live turn must not block
  // queueing, and one that outlives the turn must not block the next send.
  const manualCompacting = useTurnStore(
    (s) => s.byId.get(sessionId)?.manualCompacting ?? false,
  );
  const replaying = useTurnStore(
    (s) => s.byId.get(sessionId)?.replaying ?? false,
  );
  const startAction = useTurnStore((s) => s.start);
  const cancelAction = useTurnStore((s) => s.cancel);
  const enqueueAction = useTurnStore((s) => s.enqueuePending);
  const [draft, setDraft] = useState("");
  const [images, setImages] = useState<ComposerImage[]>([]);
  const imagesRef = useRef<ComposerImage[]>(images);
  imagesRef.current = images;
  const imageEpoch = useRef(0);

  useEffect(() => {
    return () => {
      revokeImages(imagesRef.current);
    };
  }, []);

  useEffect(() => {
    void fetchMediaPolicy();
  }, []);

  // A single message larger than this is an accidental paste, not a useful
  // turn: the backend may otherwise try to compact an empty session and fail.
  const applyDraft = (next: string) => {
    if (draftTooLong(next)) {
      setDraft("");
      useToastStore.getState().showToast(DRAFT_TOO_LONG, "error", 5000, "composer-size");
      return;
    }
    setDraft(next);
  };
  useEffect(() => {
    imageEpoch.current += 1;
    setDraft("");
    setImages((current) => {
      revokeImages(current);
      return [];
    });
  }, [sessionId]);

  // Recall hand-off: a queued bubble pulled back from the transcript appends to
  // whatever is already being written — never replaces it — and takes the caret.
  useEffect(() => {
    const unregister = registerComposer(sessionId);
    const unsubscribe = subscribeComposerAppend((target, text, recalled = []) => {
      if (target !== sessionId) return;
      setDraft((current) =>
        current.trim() ? `${current.trimEnd()}\n\n${text}` : text,
      );
      if (recalled.length > 0) {
        setImages((current) => [
          ...current,
          ...recalled.map((ref, index) => ({
            id: `recall-${ref}-${current.length + index}`,
            phase: "ready" as const,
            kind: parseMediaRef(ref)?.kind ?? "image",
            ref,
            previewUrl: "",
          })),
        ]);
      }
      const view = viewOf(boxRef.current);
      view.requestAnimationFrame(() => {
        editorRef.current?.focus();
      });
    });
    return () => {
      unsubscribe();
      unregister();
    };
  }, [sessionId]);

  const startAgent = (input: string, refs: string[]) =>
    startAction(sessionId, input, false, refs);
  const cancelAgent = () => {
    cancelAction(sessionId);
  };
  const setThinkingTier = useSessionStore((s) => s.setThinkingTier);
  const setContextMode = useSessionStore((s) => s.setContextMode);
  const thinkingTier = useSessionStore((s) => {
    const slice = s.byId.get(sessionId);
    return slice?.pendingThinkingTier ?? slice?.thinkingTier ?? "medium";
  });
  const contextMode = useSessionStore((s) => {
    const slice = s.byId.get(sessionId);
    return slice?.pendingContextMode ?? slice?.contextMode ?? "standard";
  });
  const acpPreset = useSessionStore(
    (s) => s.byId.get(sessionId)?.acpPreset ?? null,
  );
  const acpConfigOptions = useSessionStore(
    (s) => s.byId.get(sessionId)?.acpConfigOptions ?? EMPTY_ACP_OPTIONS,
  );
  const acpHandoffPending = useSessionStore(
    (s) => s.byId.get(sessionId)?.acpHandoffPending ?? false,
  );
  const activePrimary = useSessionStore((s) => {
    const slice = s.byId.get(sessionId);
    return slice?.activePrimary ?? s.activePrimary;
  });
  const primaryAgents = useSessionStore((s) => s.primaryAgents);
  const stopSubagent = useSessionStore((s) => s.stopSubagent);
  const childBusy = useSessionStore((s) =>
    sessionBusy(findSessionById(s, sessionId)),
  );
  const pendingPrimaryId = useSessionStore((s) => {
    const slice = s.byId.get(sessionId);
    return slice?.pendingPrimaryId ?? null;
  });
  const setActivePrimary = useSessionStore((s) => s.setPrimary);
  const sessionModelId = useSessionStore(
    (s) => s.byId.get(sessionId)?.modelId ?? null,
  );
  const availableModels = useSessionStore((s) => s.availableModels);
  const activeModelModalities =
    availableModels.find((model) => model.id === sessionModelId)?.modalities ?? [];
  const supportsModality = (kind: MediaKind) =>
    activeModelModalities.includes(kind);
  const readyRefs = images.flatMap((image) =>
    image.phase === "ready" && image.ref ? [image.ref] : [],
  );
  const imagesBusy = images.some((image) => image.phase === "uploading");
  const unsupportedKinds = images
    .filter((image) => !supportsModality(image.kind))
    .map((image) => image.kind);
  const imagesMasked = unsupportedKinds.length > 0;
  const unsupportedNotice = unsupportedModalityMessage(unsupportedKinds);
  const imagesBlockSend = imagesBusy || imagesMasked;
  const hasBody = draft.trim().length > 0 || readyRefs.length > 0;
  const tooLong = messageTooLong(draft);

  const boxRef = useRef<HTMLDivElement>(null);
  const editorRef = useRef<MentionEditorHandle>(null);
  const mentionSig = useKnowledgeStore((s) => {
    const kb = getKnowledgeBucket(s);
    return mentionNodesSignature(kb.nodes, kb.root);
  });
  const candidates = useMemo(() => parseMentionCandidates(mentionSig), [mentionSig]);
  const loadKnowledge = useKnowledgeStore((s) => s.load);
  const knowledgeAsked = useRef(false);
  const sendBtnRef = useRef<HTMLButtonElement>(null);
  const draggingRef = useRef(false);
  const dragStartRef = useRef({ y: 0, h: 0 });
  const rafRef = useRef<number | null>(null);
  const rafViewRef = useRef<Window>(window);

  const cancelDragFrame = () => {
    if (rafRef.current == null) return;
    rafViewRef.current.cancelAnimationFrame(rafRef.current);
    rafRef.current = null;
  };

  // Cancel any pending resize frame on unmount to avoid writing to a
  // detached textarea.
  useEffect(() => () => cancelDragFrame(), []);

  const applyResize = (clientY: number) => {
    rafRef.current = null;
    const box = boxRef.current;
    if (!box) return;
    const deltaY = dragStartRef.current.y - clientY;
    const newH = Math.max(36, dragStartRef.current.h + deltaY);
    box.style.height = `${newH}px`;
    box.style.maxHeight = "none";
  };

  // A drag writes a fixed height onto the box and lifts the max-height cap.
  // The dragged height belongs to the gesture, not to the draft: releasing the
  // handle keeps it even on an empty composer (pre-sizing the input is the
  // common case). Only clearing the draft drops it back to content height
  // (one line) — see the effect below.
  const releaseCustomHeight = () => {
    const box = boxRef.current;
    if (!box) return;
    box.style.height = "";
    box.style.maxHeight = "";
  };

  useEffect(() => {
    if (draft.trim().length > 0) return;
    releaseCustomHeight();
  }, [draft]);

  // Pointer Events + setPointerCapture: once captured, every subsequent
  // pointermove/pointerup for this pointer is delivered to the handle — even
  // if the cursor leaves the element, the window, or moves over an iframe.
  // This is what makes the drag robust (no more "drag a few px then snap back").
  const onResizeStart = (e: React.PointerEvent) => {
    e.preventDefault();
    const box = boxRef.current;
    if (!box) return;
    draggingRef.current = true;
    dragStartRef.current = { y: e.clientY, h: box.offsetHeight };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    paintDragCursor(e.currentTarget, true);
  };

  const onResizeEnd = (e: React.PointerEvent) => {
    if (!draggingRef.current) return;
    draggingRef.current = false;
    cancelDragFrame();
    const el = e.currentTarget as HTMLElement;
    if (el.hasPointerCapture?.(e.pointerId))
      el.releasePointerCapture(e.pointerId);
    paintDragCursor(el, false);
  };

  const onResizeMove = (e: React.PointerEvent) => {
    if (!draggingRef.current) return;
    // Coalesce high-frequency move events into a single style write per frame.
    const y = e.clientY;
    cancelDragFrame();
    const view = viewOf(e.currentTarget);
    rafViewRef.current = view;
    rafRef.current = view.requestAnimationFrame(() => applyResize(y));
  };

  const isRunning = runState === "running" || runState === "cancelling";
  // Visible equals runnable: sending requires either a Native model or an active ACP CLI.
  const hasModel = availableModels.length > 0 || Boolean(acpPreset);
  const connBlocked = connection !== "connected" || isRunning || replaying;
  // Stop is the one control that must survive a live turn: `connBlocked`
  // folds in `isRunning`, which is exactly the state a stop exists to
  // interrupt. Only a dead connection blocks the cancel RPC.
  const stopBlocked = connection !== "connected";
  const isBlocked = connBlocked || !hasModel;
  // While a turn is live, the composer queues instead of starting: the server
  // owns the queue (memory-only) and injects it at the next request seam.
  //
  // `manualCompacting` is deliberately not part of this gate: an auto compaction runs
  // *inside* a live turn and the queue is drained at the next seam — i.e. after
  // the compaction — so the message lands in the fresh transcript and the turn
  // keeps stepping to answer it. A standalone compaction (idle session) is
  // still unreachable here: `isRunning` is false, so the send skin stays
  // disabled by `isBlocked`.
  const canQueue =
    isRunning && connection === "connected" && !replaying && hasModel;
  const showQueueAction = canQueue && hasBody;
  const placeholder = composerPlaceholder({
    connected: connection === "connected",
    hasModel,
    manualCompacting: manualCompacting && !isRunning,
    queuing: canQueue,
  });
  // One button, three skins: send while idle, queue while a turn runs and a
  // draft exists, cancel while it runs without one.
  const sendAction: "send" | "queue" | "cancel" = !isRunning
    ? "send"
    : showQueueAction
      ? "queue"
      : "cancel";

  const clearSentImages = (sentIds: Set<string>) => {
    setImages((current) => {
      const keep: ComposerImage[] = [];
      for (const image of current) {
        if (sentIds.has(image.id)) {
          if (image.previewUrl) URL.revokeObjectURL(image.previewUrl);
        } else {
          keep.push(image);
        }
      }
      return keep;
    });
  };

  const submit = (e?: FormEvent) => {
    e?.preventDefault();
    if (tooLong) {
      useToastStore.getState().showToast(MESSAGE_TOO_LONG, "error", 5000, "composer-size");
      return;
    }
    const trimmed = draft.trim();
    if (!hasBody) return;
    if (imagesBusy) return;
    if (imagesMasked) {
      useToastStore.getState().showToast(unsupportedNotice, "error");
      return;
    }
    const sentIds = new Set(images.map((image) => image.id));
    if (isRunning) {
      if (!canQueue) return;
      void enqueueAction(sessionId, trimmed, readyRefs).then((ok) => {
        if (!ok) return;
        setDraft((current) => (current === draft ? "" : current));
        clearSentImages(sentIds);
      });
      return;
    }
    if (connBlocked) return;
    if (!hasModel) {
      useToastStore
        .getState()
        .showToast("Add a model in Settings first", "error");
      return;
    }
    if (startAgent(trimmed, readyRefs)) {
      setDraft("");
      clearSentImages(sentIds);
    }
  };

  const onPasteImage = (event: ClipboardEvent) => {
    // Reject an oversized text paste before Tiptap builds a document for it.
    const pastedText = event.clipboardData?.getData("text/plain") ?? "";
    if (draftTooLong(pastedText)) {
      event.preventDefault();
      setDraft("");
      useToastStore.getState().showToast(DRAFT_TOO_LONG, "error", 5000, "composer-size");
      return true;
    }
    const policy = currentMediaPolicy();
    const files = clipboardMediaFiles(event.clipboardData, policy);
    if (files.length === 0) return false;
    event.preventDefault();
    const maxParts = policy.max_parts_per_request;
    let remaining = maxParts - imagesRef.current.length;
    if (remaining <= 0) {
      useToastStore
        .getState()
        .showToast(`Up to ${maxParts} attachments`, "error");
      return true;
    }
    const validFiles: Array<{ file: File; kind: MediaKind }> = [];
    let overflowed = false;
    for (const file of files) {
      const check = validateFileAgainstPolicy(file, policy);
      if (!check.ok) {
        useToastStore.getState().showToast(check.error, "error");
        continue;
      }
      // Can't send => block before uploading (single budget & capability gate).
      if (!supportsModality(check.kind)) {
        useToastStore
          .getState()
          .showToast(unsupportedModalityMessage([check.kind]), "error");
        continue;
      }
      if (remaining <= 0) {
        overflowed = true;
        continue;
      }
      remaining -= 1;
      validFiles.push({ file, kind: check.kind });
    }
    if (overflowed) {
      useToastStore
        .getState()
        .showToast(`Up to ${maxParts} attachments`, "error");
    }
    const epoch = imageEpoch.current;
    for (const { file, kind } of validFiles) {
      const id = `media-${Date.now()}-${Math.random().toString(16).slice(2)}`;
      void (async () => {
        let previewUrl = "";
        try {
          if (kind === "image") {
            previewUrl = URL.createObjectURL(file);
          }
          setImages((current) => [
            ...current,
            { id, phase: "uploading", kind, previewUrl, filename: file.name },
          ]);
          const uploaded = await uploadMedia(file, file.name || undefined);
          if (imageEpoch.current !== epoch) {
            if (previewUrl) URL.revokeObjectURL(previewUrl);
            return;
          }
          if (previewUrl) {
            URL.revokeObjectURL(previewUrl);
            previewUrl = "";
          }
          setImages((current) =>
            current.map((image) =>
              image.id === id
                ? {
                    ...image,
                    phase: "ready",
                    kind: uploaded.kind,
                    ref: uploaded.ref,
                    previewUrl: "",
                  }
                : image,
            ),
          );
        } catch (error) {
          if (previewUrl) URL.revokeObjectURL(previewUrl);
          if (imageEpoch.current !== epoch) return;
          setImages((current) => current.filter((image) => image.id !== id));
          useToastStore
            .getState()
            .showToast(
              error instanceof Error ? error.message : "Could not add the attachment",
              "error",
            );
        }
      })();
    }
    return true;
  };

  const removeImage = (id: string) => {
    setImages((current) => {
      const image = current.find((entry) => entry.id === id);
      if (image?.previewUrl) URL.revokeObjectURL(image.previewUrl);
      return current.filter((entry) => entry.id !== id);
    });
  };

  const submitFromKeys = () => {
    if (isBlocked && !canQueue) return;
    const btn = sendBtnRef.current;
    if (btn) {
      btn.classList.remove("send-press");
      void btn.offsetWidth;
      btn.classList.add("send-press");
    }
    submit();
  };

  if (subagentView) {
    return (
      <div
        data-testid="subagent-controls"
        className={`${composerCardClass} focus-within:border-(--_dk-line-visible)`}
      >
        <div className="flex min-w-0 items-center gap-1 px-1.5 py-1">
          <div className="flex min-w-0 flex-1 items-center gap-1">
            <ModelSwitcher sessionId={sessionId} disabled={connBlocked} />
          </div>
          <div className="flex shrink-0 items-center gap-1">
            <ThinkSlider
              sessionId={sessionId}
              value={thinkingTier}
              disabled={connBlocked}
              onChange={(tier) => setThinkingTier(sessionId, tier)}
            />
            <div className="mx-0.5 h-3.5 w-px shrink-0 bg-(--_dk-line)" />
            <ContextModeToggle
              mode={contextMode}
              disabled={connBlocked}
              onChange={(mode) => setContextMode(sessionId, mode)}
            />
            {/* Ring next to the context-mode button: with no draft row there is
                no floating action row to host it. Read-only: a child has no
                Compaction action of its own. */}
            <span className="relative ml-0.5 flex h-[30px] w-[30px] shrink-0 items-center justify-center overflow-visible">
              <ShapeBlur
                shape="radial"
                size={34}
                inset={{ left: -2, top: -2 }}
                strength={6}
                maskSolid={40}
                tintColor="var(--_dk-editor)"
                tint={0.66}
              />
              <ContextUsageRing sessionId={sessionId} readOnly />
            </span>
            {/* WP-086: stop only — a child never takes user turns. Hidden while idle. */}
            {(childBusy || isRunning) && (
              <button
                type="button"
                data-testid="subagent-stop"
                aria-label={i18n.t("session.stopSubagent")}
                title={i18n.t("common.stop")}
                disabled={stopBlocked}
                onClick={() => stopSubagent(sessionId)}
                className="ml-0.5 flex h-[22px] w-[22px] shrink-0 items-center justify-center rounded text-(--_dk-text-muted) hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-text-primary) disabled:cursor-not-allowed disabled:opacity-40"
              >
                <svg
                  width="12"
                  height="12"
                  viewBox="0 0 12 12"
                  fill="currentColor"
                  aria-hidden="true"
                >
                  <rect x="1" y="1" width="10" height="10" rx="1.5" />
                </svg>
              </button>
            )}
          </div>
        </div>
      </div>
    );
  }

  return (
    <form
      onSubmit={submit}
      className={`${composerCardClass} shrink-0 focus-within:border-(--_dk-line-visible)`}
    >
      <div className="flex min-w-0 items-center gap-1 overflow-hidden px-1.5 py-1">
        <div className="flex min-w-0 flex-1 items-center gap-1">
          <EngineSwitcher sessionId={sessionId} disabled={connBlocked} />
          {acpPreset ? (
            <AcpOptionControls
              sessionId={sessionId}
              options={acpConfigOptions}
              disabled={connBlocked}
            />
          ) : (
            <>
              <AgentPicker
                sessionId={sessionId}
                agents={primaryAgents}
                activeId={activePrimary}
                pendingId={pendingPrimaryId}
                disabled={connBlocked}
                onChange={(id: string) => {
                  setActivePrimary(sessionId, id);
                }}
              />
              <ModelSwitcher sessionId={sessionId} disabled={connBlocked} />
            </>
          )}
        </div>
        {acpPreset ? null : (
          <div className="flex shrink-0 items-center gap-1">
            <ThinkSlider
              sessionId={sessionId}
              value={thinkingTier}
              disabled={connBlocked}
              onChange={(tier) => setThinkingTier(sessionId, tier)}
            />
            <div className="mx-0.5 h-3.5 w-px shrink-0 bg-(--_dk-line)" />
            <ContextModeToggle
              mode={contextMode}
              disabled={connBlocked}
              onChange={(mode) => setContextMode(sessionId, mode)}
            />
          </div>
        )}
      </div>
      {acpHandoffPending ? (
        <div
          data-testid="acp-handoff-pending"
          className="mx-3 mb-1 rounded bg-(--_dk-editor) px-2 py-1 text-[11px] text-(--_dk-text-muted)"
        >
          {i18n.t("settings.cli.handoffPending")}
        </div>
      ) : null}
      <div className="mx-3 border-t border-(--_dk-line)" />
      {images.length > 0 ? (
        <div
          data-testid="composer-images"
          className="flex flex-wrap gap-1.5 px-3 pt-2"
        >
          {images.map((image) => {
            const unsupported = !supportsModality(image.kind);
            return image.phase === "ready" && image.ref ? (
              <ImageThumb
                key={image.id}
                mediaRef={image.ref}
                masked={unsupported}
                onRemove={() => removeImage(image.id)}
              />
            ) : (
              <span
                key={image.id}
                className="relative inline-flex max-h-[120px] max-w-[180px] items-center gap-1.5 overflow-hidden rounded-md border border-(--_dk-line) bg-(--_dk-editor) px-2 py-1 text-xs"
              >
                {image.previewUrl ? (
                  <img
                    src={image.previewUrl}
                    alt=""
                    className="max-h-[120px] max-w-[160px] object-contain"
                  />
                ) : (
                  <span className="truncate text-(--_dk-text-muted)">
                    {image.filename || image.kind.toUpperCase()}
                  </span>
                )}
                {unsupported ? (
                  <span className="absolute inset-0 flex items-center justify-center bg-black/55 text-xs text-white">
                    Unsupported
                  </span>
                ) : null}
                <button
                  type="button"
                  aria-label="Remove image"
                  className="absolute right-0.5 top-0.5 flex h-4 w-4 items-center justify-center rounded-full bg-black/60 text-[10px] leading-none text-white"
                  onClick={() => removeImage(image.id)}
                >
                  ×
                </button>
              </span>
            );
          })}
        </div>
      ) : null}
      <div
        ref={boxRef}
        className="relative flex max-h-48 flex-col overflow-hidden rounded-b-[calc(var(--radius-sm)-1px)]"
      >
        {/* The draft scrolls in this wrapper, never in `boxRef` itself: an
            `overflow-hidden` box is still a scroll container, so the caret
            reveal would scroll it and drag the absolutely positioned overlays
            (drag handle, action row) up along with the text. The wrapper spans
            the whole box, so the draft runs under the row — `boxRef` stays the
            clipping frame, the overlays just float above the text. */}
        <div className="min-h-0 flex-auto overflow-y-auto">
          <MentionEditor
            handle={editorRef}
            label="Message the agent"
            sourceId={sessionId}
            value={draft}
            placeholder={placeholder}
            candidates={candidates}
            className="mention-composer-input w-full px-3 pt-2 pb-11 text-sm text-(--_dk-text-primary)"
            submitOnEnter
            onChange={applyDraft}
            onSubmit={submitFromKeys}
            onPaste={onPasteImage}
            onMentionDrop
            enableSkills
            onFocus={() => {
              noteComposerFocus(sessionId);
              if (knowledgeAsked.current) return;
              knowledgeAsked.current = true;
              if (getKnowledgeBucket(useKnowledgeStore.getState()).nodes.length === 0)
                void loadKnowledge();
            }}
          />
        </div>
        {/* Top-right drag handle */}
        <div
          className="absolute right-0.5 top-0 flex h-4 w-6 cursor-ns-resize items-center justify-center text-(--_dk-text-disabled) select-none"
          style={{ touchAction: "none" }}
          onPointerDown={onResizeStart}
          onPointerMove={onResizeMove}
          onPointerUp={onResizeEnd}
          onPointerCancel={onResizeEnd}
        >
          <svg width="10" height="10" viewBox="0 0 10 10" fill="currentColor">
            <circle cx="2" cy="2" r="1" />
            <circle cx="5" cy="2" r="1" />
            <circle cx="8" cy="2" r="1" />
          </svg>
        </div>
        {/* Floating action row. Bell (fill = state) and ring (a circle on its
            own) stay bare; only the send/cancel action buttons carry the 66%
            glass fill + blur (actionButtonGlass) so scrolled draft text under
            them is softly obscured instead of colliding. */}
        <div className="absolute right-2 bottom-2 z-10 flex items-center gap-1.5">
          <NotificationBell sessionId={sessionId} />
          {/* Ring container stays ring-sized (30×30); overflow-visible keeps the
              blur halo from being clipped — it spills out as a pure visual
              overlay and never contributes to layout size. */}
          <span className="relative flex h-[30px] w-[30px] items-center justify-center overflow-visible">
            {/* EXPERIMENTAL ShapeBlur test — sits under the ring (DOM order).
                Delete or move freely; does not touch ProgressiveBlur. */}
            <ShapeBlur
              shape="radial"
              size={34}
              inset={{ left: -2, top: -2 }}
              strength={6}
              maskSolid={40}
              tintColor="var(--_dk-editor)"
              tint={0.66}
            />
            <ContextUsageRing sessionId={sessionId} />
          </span>
          {/* One button, three skins. The glyphs share a single grid cell and
              cross-scale on the spot: the outgoing icon shrinks away while the
              incoming one grows in, so a state change reads as one gesture
              instead of an instant glyph swap. `sendAction` owns the behaviour
              (type / disabled / onClick / title), the stacked layers own the
              look. The box never remounts, so Enter's press feedback and focus
              survive a swap; both live-turn skins keep the breathing edge glow. */}
          <button
            ref={sendBtnRef}
            type={sendAction === "send" ? "submit" : "button"}
            disabled={
              (sendAction === "send" &&
                (isBlocked || !hasBody || tooLong || imagesBlockSend)) ||
              (sendAction === "queue" && (tooLong || imagesBlockSend))
            }
            onClick={
              sendAction === "send"
                ? undefined
                : sendAction === "queue"
                  ? () => submit()
                  : cancelAgent
            }
            className={`${actionButtonGlass} flex h-[30px] w-[30px] shrink-0 items-center justify-center rounded-md border border-(--_dk-border-strong) text-(--_dk-text-primary) transition-transform duration-100 hover:brightness-110 active:scale-90 active:brightness-90 disabled:cursor-not-allowed disabled:opacity-40 disabled:brightness-100${
              isRunning ? " send-spin-glow" : ""
            }`}
            title={
              sendAction !== "cancel" && tooLong
                ? MESSAGE_TOO_LONG
                : sendAction !== "cancel" && imagesMasked
                  ? unsupportedNotice
                  : sendAction !== "cancel" && imagesBusy
                  ? "Waiting for attachments to upload"
                  : sendAction === "send"
                    ? "Send"
                    : sendAction === "queue"
                      ? "Queue for the next step"
                      : "Cancel"
            }
          >
            <span className="composer-action-icons">
              <svg
                data-on={sendAction === "send"}
                width="14"
                height="14"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2.5"
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                <path d="M5 12h14M12 5l7 7-7 7" />
              </svg>
              {/* The same arrow turned 90° counter-clockwise (up): a queued
                  message waits for the next request seam, it does not send. */}
              <svg
                data-on={sendAction === "queue"}
                className="-rotate-90"
                width="14"
                height="14"
                viewBox="0 0 24 24"
                fill="none"
                stroke="currentColor"
                strokeWidth="2.5"
                strokeLinecap="round"
                strokeLinejoin="round"
              >
                <path d="M5 12h14M12 5l7 7-7 7" />
              </svg>
              {/* The cancel skin carries a pair of its own (stop square ↔ the
                  cancelling swirl), stacked the same way inside it, so the
                  spinner grows in as the square shrinks away. */}
              <span
                data-on={sendAction === "cancel"}
                className="composer-action-icons"
              >
                <svg
                  data-on={runState === "cancelling"}
                  className="h-4 w-4 animate-spin"
                  viewBox="0 0 24 24"
                  fill="none"
                >
                  <circle
                    cx="12"
                    cy="12"
                    r="10"
                    stroke="currentColor"
                    strokeWidth="3"
                    opacity="0.25"
                  />
                  <path
                    d="M12 2a10 10 0 0 1 10 10"
                    stroke="currentColor"
                    strokeWidth="3"
                    strokeLinecap="round"
                  />
                </svg>
                <svg
                  data-on={runState !== "cancelling"}
                  width="12"
                  height="12"
                  viewBox="0 0 12 12"
                  fill="currentColor"
                >
                  <rect x="1" y="1" width="10" height="10" rx="1.5" />
                </svg>
              </span>
            </span>
          </button>
        </div>
      </div>
    </form>
  );
}