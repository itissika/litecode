import { beforeEach, describe, expect, it, vi } from "vitest";

import type { SessionFolder, SessionInfo } from "../api/types";
import { useConnectionStore } from "./connectionStore";
import {
  EMPTY_SESSION_BUCKET,
  getSessionBucket,
  useSessionStore,
  type WorkspaceSessionBucket,
} from "./sessionStore";
import { FALLBACK_WORKSPACE_BUCKET } from "./workspaceScope";

function session(id: string, patch: Partial<SessionInfo> = {}): SessionInfo {
  return {
    id,
    project: "/p",
    updated_at: 1,
    preview: id,
    running: false,
    turn: null,
    agent_id: "default",
    api_model_id: "m",
    ...patch,
  };
}

function folder(id: string, name: string, sortOrder: number): SessionFolder {
  return { id, name, sort_order: sortOrder };
}

function seedBucket(patch: Partial<WorkspaceSessionBucket>) {
  useSessionStore.setState((s) => ({
    byWorkspace: {
      ...s.byWorkspace,
      [FALLBACK_WORKSPACE_BUCKET]: {
        ...(s.byWorkspace[FALLBACK_WORKSPACE_BUCKET] ?? EMPTY_SESSION_BUCKET),
        ...patch,
      },
    },
  }));
}

function bucket() {
  return getSessionBucket(useSessionStore.getState());
}

let sendRpc: ReturnType<typeof vi.fn>;
const flush = () => new Promise((resolve) => setTimeout(resolve, 0));

beforeEach(() => {
  sendRpc = vi.fn(async () => ({}));
  useConnectionStore.setState({ state: "connected", sendRpc } as never);
  useSessionStore.setState({
    byWorkspace: {},
    deletedSessionIds: {},
  });
});

describe("session layout store", () => {
  it("renames optimistically and trims the wire title", () => {
    seedBucket({ sessions: [session("s1", { title: "Old" })] });

    useSessionStore.getState().renameSession("s1", "  New title  ");

    expect(bucket().sessions[0].title).toBe("New title");
    expect(sendRpc).toHaveBeenCalledWith("session/rename", {
      id: "s1",
      title: "New title",
    });
  });

  it("rolls a failed rename back to the previous title", async () => {
    sendRpc.mockRejectedValueOnce(new Error("nope"));
    seedBucket({ sessions: [session("s1", { title: "Old" })] });

    useSessionStore.getState().renameSession("s1", "New");
    expect(bucket().sessions[0].title).toBe("New");

    await flush();
    expect(bucket().sessions[0].title).toBe("Old");
  });

  it("moves optimistically and can clear the folder", () => {
    seedBucket({ sessions: [session("s1", { folder_id: "f1" })] });

    useSessionStore.getState().moveSession("s1", "f2");
    expect(bucket().sessions[0].folder_id).toBe("f2");
    expect(sendRpc).toHaveBeenCalledWith("session/move", {
      id: "s1",
      folder_id: "f2",
    });

    useSessionStore.getState().moveSession("s1", null);
    expect(bucket().sessions[0].folder_id).toBeNull();
  });

  it("deleting a folder ungroups its sessions and rolls back on failure", async () => {
    sendRpc.mockRejectedValueOnce(new Error("nope"));
    seedBucket({
      sessions: [
        session("s1", { folder_id: "f1" }),
        session("s2", { folder_id: "f2" }),
      ],
      folders: [folder("f1", "Work", 0), folder("f2", "Other", 1)],
    });

    useSessionStore.getState().deleteFolder("f1");
    expect(bucket().folders.map((f) => f.id)).toEqual(["f2"]);
    expect(bucket().sessions[0].folder_id).toBeNull();
    expect(bucket().sessions[1].folder_id).toBe("f2");

    await flush();
    expect(bucket().folders.map((f) => f.id)).toEqual(["f1", "f2"]);
    expect(bucket().sessions[0].folder_id).toBe("f1");
  });

  it("onWorkspaceSessionList sorts folders cleanly", () => {
    useSessionStore
      .getState()
      .onWorkspaceSessionList(
        FALLBACK_WORKSPACE_BUCKET,
        [session("s1")],
        [folder("f2", "B", 2), folder("f1", "A", 1)],
      );
    expect(bucket().folders.map((f) => f.id)).toEqual(["f1", "f2"]);
  });

  it("reorders folders optimistically and appends unlisted ids", () => {
    seedBucket({
      folders: [
        folder("f1", "A", 0),
        folder("f2", "B", 1),
        folder("f3", "C", 2),
      ],
    });

    useSessionStore.getState().reorderFolders(["f3", "f1"]);

    const folders = bucket().folders;
    expect(folders.map((f) => f.id)).toEqual(["f3", "f1", "f2"]);
    expect(folders.map((f) => f.sort_order)).toEqual([0, 1, 2]);
    expect(sendRpc).toHaveBeenCalledWith("session/folder/reorder", {
      ids: ["f3", "f1", "f2"],
    });
  });

  it("rolls a failed reorder back", async () => {
    sendRpc.mockRejectedValueOnce(new Error("nope"));
    seedBucket({
      folders: [folder("f1", "A", 0), folder("f2", "B", 1)],
    });

    useSessionStore.getState().reorderFolders(["f2", "f1"]);
    expect(bucket().folders.map((f) => f.id)).toEqual(["f2", "f1"]);

    await flush();
    expect(bucket().folders.map((f) => f.id)).toEqual(["f1", "f2"]);
  });

  it("createFolder adds the reply id only when the list push missed it", async () => {
    sendRpc.mockResolvedValueOnce({ folder_id: "f9" });
    useSessionStore.getState().createFolder("New", "session");
    await flush();
    expect(bucket().folders.map((f) => f.id)).toEqual(["f9"]);
  });
});
