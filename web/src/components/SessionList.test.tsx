/**
 * Sidebar session list. The server lists subagent CHILD sessions too (the roster
 * needs them to label a never-subscribed child), so the sidebar must show roots
 * only — otherwise every launched worker appears as a session of its own.
 */
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
} from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { BotInfo, SessionInfo } from "../api/types";
import { EMPTY_BOT_BUCKET, useBotStore } from "../stores/botStore";
import { FALLBACK_WORKSPACE_BUCKET } from "../stores/workspaceScope";
import { useConnectionStore } from "../stores/connectionStore";
import { getSessionBucket, useSessionStore } from "../stores/sessionStore";
import { useUnreadStore } from "../stores/unreadStore";
import { bindDockview } from "../dockview/workbench/host";
import { BOT_DRAG_MIME, SESSION_DRAG_MIME } from "./dnd/sessionDnd";
import { SessionList } from "./SessionList";

function session(id: string, patch: Partial<SessionInfo> = {}): SessionInfo {
  return {
    id,
    project: "/p",
    updated_at: 0,
    preview: id,
    running: false,
    turn: null,
    agent_id: "default",
    api_model_id: "m",
    ...patch,
  };
}

beforeEach(() => {
  window.localStorage.clear();
  useUnreadStore.setState({ unread: {} });
  useSessionStore.setState({ byWorkspace: {} });
  useBotStore.setState({ byWorkspace: {} });
});

afterEach(() => {
  cleanup();
  bindDockview(null);
  useUnreadStore.setState({ unread: {} });
  useSessionStore.setState({ byWorkspace: {} });
  useBotStore.setState({ byWorkspace: {} });
  useConnectionStore.setState({ state: "disconnected" } as never);
  vi.restoreAllMocks();
});

describe("SessionList — folders and titles", () => {
  it("groups roots by folder, keeps empty folders, and shows ungrouped", async () => {
    const filed = session("s-filed", {
      preview: "filed work",
      folder_id: "f1",
    });
    const loose = session("s-loose", { preview: "loose work" });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({
        sessions: [filed, loose],
        folders: [
          { id: "f1", name: "Work", sort_order: 0 },
          { id: "f2", name: "Archive", sort_order: 1 },
        ],
      })),
    } as never);

    render(<SessionList />);

    expect(await screen.findByText("Work")).toBeTruthy();
    expect(screen.getByText("Archive")).toBeTruthy();
    expect(screen.getByText("filed work")).toBeTruthy();
    expect(screen.getByText("loose work")).toBeTruthy();
    expect(screen.getByText("Sessions")).toBeTruthy();
    expect(screen.getByText("Empty")).toBeTruthy();

    const folderHeader = screen.getByRole("button", {
      name: "Collapse folder: Work",
    });
    expect(folderHeader.className).toContain("h-9");
    expect(folderHeader.className).toContain("pr-12");
    expect(folderHeader.className).toContain("text-[11px]");

    const groupHeader = screen.getByText("Sessions").closest("button");
    expect(groupHeader?.className).toContain("h-9");
    expect(groupHeader?.className).toContain("pr-12");

    const emptyFolder = screen.getByText("Empty").parentElement;
    expect(emptyFolder?.className).toContain("h-9");
    expect(emptyFolder?.className).toContain("text-[11px]");
  });

  it("orders folders by sort_order, not arrival order", async () => {
    const first = session("s1", { preview: "one" });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({
        sessions: [first],
        folders: [
          { id: "f2", name: "Second", sort_order: 2 },
          { id: "f1", name: "First", sort_order: 1 },
        ],
      })),
    } as never);

    render(<SessionList />);
    await screen.findByText("Second");
    const headers = screen.getAllByRole("button", {
      name: /Collapse folder: (Second|First)/,
    });
    expect(headers[0]?.textContent).toContain("First");
    expect(headers[1]?.textContent).toContain("Second");
  });

  it("shows the title override instead of the auto preview", async () => {
    const titled = session("s1", {
      preview: "auto preview",
      title: "Release checklist",
    });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({ sessions: [titled], folders: [] })),
    } as never);

    render(<SessionList />);

    expect(await screen.findByText("Release checklist")).toBeTruthy();
    expect(screen.queryByText("auto preview")).toBeNull();
  });

  it("starts renaming on double-click", async () => {
    const target = session("s1", { preview: "auto preview" });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({ sessions: [target], folders: [] })),
    } as never);

    render(<SessionList />);
    fireEvent.doubleClick(await screen.findByText("auto preview"));

    expect(
      screen.getByRole("textbox", { name: "Session title" }),
    ).toBeTruthy();
  });

  it("renames a folder inline without toggling its collapse state", async () => {
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") {
        return {
          sessions: [],
          folders: [{ id: "f1", name: "Work", sort_order: 0 }],
        };
      }
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    const header = await screen.findByRole("button", {
      name: "Collapse folder: Work",
    });
    header.focus();
    fireEvent.contextMenu(header);
    fireEvent.click(await screen.findByRole("menuitem", { name: "Rename folder" }));

    const input = screen.getByRole("textbox", { name: "Folder name" });
    expect(document.activeElement).toBe(input);
    fireEvent.change(input, { target: { value: "Plan" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(sendRpc).toHaveBeenCalledWith("session/folder/rename", {
      id: "f1",
      name: "Plan",
    });
    const renamed = await screen.findByRole("button", {
      name: "Collapse folder: Plan",
    });
    expect(renamed.getAttribute("aria-expanded")).toBe("true");
  });

  it("starts a group from a row and moves that row into it", async () => {
    const target = session("s1", { preview: "auto preview" });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") {
        return { sessions: [target], folders: [] };
      }
      if (method === "session/folder/create") return { folder_id: "f9" };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    fireEvent.contextMenu(await screen.findByText("auto preview"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "New group" }));

    expect(sendRpc).toHaveBeenCalledWith("session/folder/create", {
      name: "New group",
      scope: "session",
    });
    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith("session/move", {
        id: "s1",
        folder_id: "f9",
      }),
    );
    const input = await screen.findByRole("textbox", { name: "Folder name" });
    expect((input as HTMLInputElement).value).toBe("New group");
  });

  it("groups two sessions when one row is dropped on another", async () => {
    const first = session("s1", { preview: "first work" });
    const second = session("s2", { preview: "second work" });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") {
        return { sessions: [first, second], folders: [] };
      }
      if (method === "session/folder/create") return { folder_id: "f9" };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    fireEvent.drop(await screen.findByText("second work"), {
      dataTransfer: {
        types: [SESSION_DRAG_MIME],
        getData: () => JSON.stringify({ kind: "session", id: "s1" }),
      },
    });

    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith("session/folder/create", {
        name: "New group",
        scope: "session",
      }),
    );
    expect(sendRpc).toHaveBeenCalledWith("session/move", {
      id: "s1",
      folder_id: "f9",
    });
    expect(sendRpc).toHaveBeenCalledWith("session/move", {
      id: "s2",
      folder_id: "f9",
    });
  });

  it("renames a session from the context menu", async () => {
    const target = session("s1", { preview: "auto preview" });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") return { sessions: [target], folders: [] };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(
      <>
        <button type="button">external</button>
        <SessionList />
      </>,
    );
    // A composer or another control may own focus when the menu opens; Rename
    // must hand focus to its inline editor, not restore it to that control.
    screen.getByRole("button", { name: "external" }).focus();
    fireEvent.contextMenu(await screen.findByText("auto preview"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "Rename session" }));

    const input = screen.getByRole("textbox", { name: "Session title" });
    expect(document.activeElement).toBe(input);
    fireEvent.change(input, { target: { value: "Renamed" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(sendRpc).toHaveBeenCalledWith("session/rename", {
      id: "s1",
      title: "Renamed",
    });
    expect(await screen.findByText("Renamed")).toBeTruthy();
  });
});

describe("SessionList — bots share the sidebar tree", () => {
  it("renders a bot row in its folder without duplicating its default session", async () => {
    const botSession = session("bot-s", { preview: "hidden bot preview" });
    const normal = session("s1", {
      preview: "normal work",
      folder_id: "f1",
    });
    const bot: BotInfo = {
      id: "b1",
      name: "Researcher",
      description: "finds papers",
      body: { system_prompt: "", tools: {}, allowed_subagents: [] },
          created_at: 1,
      session_id: "bot-s",
      position: { kind: "folder", id: "bot-folder-f1" },
      sort_order: 1,
    };
    useBotStore.setState({ byWorkspace: { [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_BOT_BUCKET, bots: [bot] } } });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") {
        return {
          sessions: [botSession, normal],
          folders: [
            { id: "bot-folder-f1", name: "Bot work", sort_order: 0 },
            { id: "f1", name: "Work", sort_order: 1 },
          ],
        };
      }
      if (method === "bot/list") return { bots: [bot] };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    expect(await screen.findByText("Researcher")).toBeTruthy();
    expect(screen.queryByText("hidden bot preview")).toBeNull();
    expect(screen.getByText("normal work")).toBeTruthy();
    expect(screen.queryByText("Bots")).toBeNull();
    expect(screen.queryByText("Sessions")).toBeNull();
    expect(screen.getByText("Bot work")).toBeTruthy();
    expect(screen.getByText("Work")).toBeTruthy();

    fireEvent.contextMenu(screen.getByText("Researcher"));
    expect(
      await screen.findByRole("menuitem", { name: "Edit bot…" }),
    ).toBeTruthy();
    expect(
      screen.getByRole("menuitem", { name: "Delete bot" }),
    ).toBeTruthy();
  });

  it("starts a bot group with bot scope", async () => {
    const bot: BotInfo = {
      id: "b1",
      name: "Researcher",
      description: "finds papers",
      body: { system_prompt: "", tools: {}, allowed_subagents: [] },
          created_at: 1,
      session_id: "bot-s",
      position: { kind: "none" },
      sort_order: 1,
    };
    const botSession = session("bot-s", { preview: "hidden bot preview" });
    useBotStore.setState({ byWorkspace: { [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_BOT_BUCKET, bots: [bot] } } });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") {
        return { sessions: [botSession], folders: [] };
      }
      if (method === "bot/list") return { bots: [bot] };
      if (method === "session/folder/create") {
        return { folder_id: "bot-folder-f9" };
      }
      if (method === "bot/update") {
        return {
          bot: { ...bot, position: { kind: "folder", id: "bot-folder-f9" } },
        };
      }
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    fireEvent.contextMenu(await screen.findByText("Researcher"));
    fireEvent.click(await screen.findByRole("menuitem", { name: "New group" }));

    expect(sendRpc).toHaveBeenCalledWith("session/folder/create", {
      name: "New group",
      scope: "bot",
    });
    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith("bot/update", {
        id: "b1",
        folder_id: "bot-folder-f9",
      }),
    );
  });

  it("renders bot-under-bot rows and drops a bot onto a parent", async () => {
    const parent: BotInfo = {
      id: "b1",
      name: "Parent",
      body: { system_prompt: "", tools: {}, allowed_subagents: [] },
      created_at: 1,
      session_id: "bot-parent",
      position: { kind: "none" },
      sort_order: 1,
    };
    const child: BotInfo = {
      id: "b2",
      name: "Child",
      body: { system_prompt: "", tools: {}, allowed_subagents: [] },
      created_at: 2,
      session_id: "bot-child",
      position: { kind: "bot", id: "b1" },
      sort_order: 2,
    };
    const other: BotInfo = {
      id: "b3",
      name: "Other",
      body: { system_prompt: "", tools: {}, allowed_subagents: [] },
      created_at: 3,
      session_id: "bot-other",
      position: { kind: "none" },
      sort_order: 3,
    };
    useBotStore.setState({ byWorkspace: { [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_BOT_BUCKET, bots: [parent, child, other] } } });
    const sendRpc = vi.fn(async (method: string, params?: unknown) => {
      if (method === "session/list") {
        return {
          sessions: [
            session("bot-parent"),
            session("bot-child"),
            session("bot-other"),
          ],
          folders: [],
        };
      }
      if (method === "bot/list") return { bots: [parent, child, other] };
      if (method === "bot/update") {
        const update = params as { id: string; parent_bot_id?: string };
        const bot = [parent, child, other].find((item) => item.id === update.id)!;
        return {
          bot: {
            ...bot,
            position: update.parent_bot_id
              ? { kind: "bot", id: update.parent_bot_id }
              : bot.position,
          },
        };
      }
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    expect(await screen.findByText("Parent")).toBeTruthy();
    expect(screen.getByText("Child")).toBeTruthy();
    const childRow = screen.getByText("Child").closest("[data-bot-parent]");
    expect(childRow?.getAttribute("data-bot-parent")).toBe("b1");

    fireEvent.drop(screen.getByText("Parent"), {
      dataTransfer: {
        types: [BOT_DRAG_MIME],
        getData: () => JSON.stringify({ kind: "bot", id: "b3" }),
      },
    });
    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith("bot/update", {
        id: "b3",
        parent_bot_id: "b1",
      }),
    );
    expect(
      screen.getByText("Other").closest("[data-bot-parent]")?.getAttribute(
        "data-bot-parent",
      ),
    ).toBe("b1");
  });

  it("does not group a session onto a bot row", async () => {
    const bot: BotInfo = {
      id: "b1",
      name: "Researcher",
      description: "finds papers",
      body: { system_prompt: "", tools: {}, allowed_subagents: [] },
          created_at: 1,
      session_id: "bot-s",
      position: { kind: "none" },
      sort_order: 1,
    };
    const botSession = session("bot-s", { preview: "hidden bot preview" });
    const normal = session("s1", { preview: "normal work" });
    useBotStore.setState({ byWorkspace: { [FALLBACK_WORKSPACE_BUCKET]: { ...EMPTY_BOT_BUCKET, bots: [bot] } } });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") {
        return { sessions: [botSession, normal], folders: [] };
      }
      if (method === "bot/list") return { bots: [bot] };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    fireEvent.drop(await screen.findByText("Researcher"), {
      dataTransfer: {
        types: [SESSION_DRAG_MIME],
        getData: () => JSON.stringify({ kind: "session", id: "s1" }),
      },
    });

    expect(sendRpc).not.toHaveBeenCalledWith(
      "session/folder/create",
      expect.anything(),
    );
    expect(sendRpc).not.toHaveBeenCalledWith(
      "session/move",
      expect.anything(),
    );
  });
});

describe("SessionList — visibility and focus markers", () => {
  it("washes every visible session and rails only the focused one", async () => {
    const shown = session("s-shown", { preview: "shown work" });
    const split = session("s-split", { preview: "split work" });
    const hidden = session("s-hidden", { preview: "hidden work" });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({
        sessions: [shown, split, hidden],
        folders: [],
      })),
    } as never);

    const panel = (sessionId: string) => ({
      id: `agent-${sessionId}`,
      params: { sessionId },
      api: { component: "agent" },
    });
    const shownPanel = panel("s-shown");
    bindDockview({
      activePanel: shownPanel,
      groups: [
        {
          api: { id: "center", location: { type: "grid" }, isVisible: true },
          activePanel: shownPanel,
          panels: [shownPanel],
        },
        {
          api: { id: "split", location: { type: "grid" }, isVisible: true },
          activePanel: panel("s-split"),
          panels: [panel("s-split")],
        },
        {
          api: { id: "sessions", location: { type: "edge" }, isVisible: true },
          activePanel: {
            id: "sessions",
            params: {},
            api: { component: "sessions" },
          },
          panels: [],
        },
      ],
      getPanel: () => undefined,
      onDidLayoutChange: () => ({ dispose: () => {} }),
    } as never);

    render(<SessionList />);

    const focusedRow = (await screen.findByText("shown work")).closest(
      "[data-session-focused]",
    );
    expect(focusedRow?.getAttribute("data-session-focused")).toBe("true");
    expect(focusedRow?.getAttribute("data-session-visible")).toBe("true");
    const focusedListRow = focusedRow?.firstElementChild as HTMLElement;
    expect(focusedListRow.className).toContain("bg-(--_dk-ix-bg-hover)");
    expect(focusedListRow.className).toContain("after:right-px");
    expect(focusedListRow.className).toContain("after:w-px");

    const visibleRow = screen.getByText("split work").closest(
      "[data-session-visible]",
    );
    expect(visibleRow?.getAttribute("data-session-visible")).toBe("true");
    expect(visibleRow?.getAttribute("data-session-focused")).toBeNull();
    const visibleListRow = visibleRow?.firstElementChild as HTMLElement;
    expect(visibleListRow.className).toContain("bg-(--_dk-ix-bg-selected)");
    expect(visibleListRow.className).not.toContain("after:right-px");

    expect(
      screen.getByText("hidden work").closest("[data-session-visible]"),
    ).toBeNull();
  });
});

describe("SessionList — unread marker", () => {
  it("lights the dot straight from the lifecycle feed", async () => {
    const target = session("s1", {
      preview: "finished work",
      running: true,
      status: "running",
    });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({ sessions: [target], folders: [] })),
    } as never);

    render(<SessionList />);
    await screen.findByText("finished work");
    expect(document.querySelector('[data-session-unread="true"]')).toBeNull();

    // No dockview is bound, so the transcript is not visible: the settle marks
    // the row through the same path the wire uses.
    act(() => {
      useSessionStore.getState().onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "s1",
        event: "turn_finished",
        turn: null,
        status: "idle",
      });
    });

    expect(
      document.querySelector('[data-session-unread="true"]'),
    ).toBeTruthy();
  });

  it("shows a dot until the mark is consumed", async () => {
    const target = session("s1", { preview: "finished work" });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({ sessions: [target], folders: [] })),
    } as never);

    render(<SessionList />);
    await screen.findByText("finished work");
    expect(
      document.querySelector('[data-session-unread="true"]'),
    ).toBeNull();

    act(() => useUnreadStore.getState().mark("s1"));
    expect(
      document.querySelector('[data-session-unread="true"]'),
    ).toBeTruthy();

    act(() => useUnreadStore.getState().consume("s1"));
    expect(
      document.querySelector('[data-session-unread="true"]'),
    ).toBeNull();
  });
});

describe("SessionList — root filtering (P7)", () => {
  it("renders roots only while the store still carries the children", async () => {
    const root = session("root-1", { preview: "root work" });
    const child = session("child-1", {
      preview: "child work",
      parent_session_id: "root-1",
      parent_call_id: "call_a",
    });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({ sessions: [root, child] })),
    } as never);

    render(<SessionList />);

    expect(await screen.findByText("root work")).toBeTruthy();
    // The child is in the store — the roster reads it from there — but the
    // sidebar must not surface it as a session of its own.
    expect(getSessionBucket(useSessionStore.getState()).sessions).toHaveLength(2);
    expect(screen.queryByText("child work")).toBeNull();
    expect(
      screen.getAllByRole("button", { name: "Delete session" }),
    ).toHaveLength(1);
  });

  it("never lists a child that arrived on the lifecycle feed first", async () => {
    const root = session("root-1", { preview: "root work" });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({ sessions: [root] })),
    } as never);

    render(<SessionList />);
    expect(await screen.findByText("root work")).toBeTruthy();

    // A child's `created` broadcast can beat the (racy) list push to the client.
    act(() => {
      useSessionStore.getState().onWorkspaceSessionLifecycle(FALLBACK_WORKSPACE_BUCKET, {
        session_id: "child-1",
        event: "created",
        project: "/p",
        agent_id: "researcher",
        parent_session_id: "root-1",
        parent_call_id: "call_a",
        updated_at: 2,
        turn: null,
      });
    });

    expect(
      getSessionBucket(useSessionStore.getState())
        .sessions.map((s) => s.id)
        .sort(),
    ).toEqual(["child-1", "root-1"]);
    expect(
      screen.getAllByRole("button", { name: "Delete session" }),
    ).toHaveLength(1);
  });

  it("still shows an empty sidebar when the list carries children only", async () => {
    const child = session("child-1", {
      preview: "child work",
      parent_session_id: "root-1",
    });
    useConnectionStore.setState({
      state: "connected",
      sendRpc: vi.fn(async () => ({ sessions: [child] })),
    } as never);

    render(<SessionList />);

    expect(await screen.findByText("No saved sessions yet.")).toBeTruthy();
  });

  it("moves an ordinary session to trash instead of hard-deleting it", async () => {
    const s1 = session("s-1", { preview: "Active work" });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") return { sessions: [s1], folders: [] };
      if (method === "bot/list") return { bots: [] };
      if (method === "session/trash") return { trashed_at: 12345 };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    await screen.findByText("Active work");
    fireEvent.click(screen.getByRole("button", { name: "Delete session" }));

    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith("session/trash", { id: "s-1" }),
    );
    expect(sendRpc).not.toHaveBeenCalledWith("session/delete", { id: "s-1" });
  });

  it("lists trashed sessions in a collapsed Trash group with hover-restore and confirmed empty-trash", async () => {
    const trashed = session("s-trash", { preview: "Old chat", trashed_at: 5000 });
    const sendRpc = vi.fn(async (method: string) => {
      if (method === "session/list") return { sessions: [trashed], folders: [] };
      if (method === "bot/list") return { bots: [] };
      if (method === "session/restore") return {};
      if (method === "session/empty_trash") return { removed: ["s-trash"] };
      return {};
    });
    useConnectionStore.setState({ state: "connected", sendRpc } as never);

    render(<SessionList />);
    const trashToggle = await screen.findByRole("button", { name: /Trash/ });
    expect(trashToggle.getAttribute("aria-expanded")).toBe("false");
    expect(screen.queryByText("Old chat")).toBeNull();

    // Expand trash group
    fireEvent.click(trashToggle);
    const rowText = await screen.findByText("Old chat");
    // No context menu on trashed session
    fireEvent.contextMenu(rowText);
    expect(screen.queryByRole("menuitem")).toBeNull();

    // Restore button calls session/restore
    fireEvent.click(screen.getByRole("button", { name: "Restore session" }));
    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith("session/restore", { id: "s-trash" }),
    );

    // Re-seed trashed item and test Empty Trash with full-screen confirm dialog
    useSessionStore.setState((state) => ({
      byWorkspace: {
        ...state.byWorkspace,
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...state.byWorkspace[FALLBACK_WORKSPACE_BUCKET],
          sessions: [trashed],
        },
      },
    }));
    fireEvent.click(await screen.findByRole("button", { name: "Empty trash" }));
    expect(await screen.findByText("Empty trash?")).toBeTruthy();
    const confirmButtons = screen.getAllByRole("button", { name: "Empty trash" });
    fireEvent.click(confirmButtons[confirmButtons.length - 1]);
    await waitFor(() =>
      expect(sendRpc).toHaveBeenCalledWith("session/empty_trash", {}),
    );
  });
});
