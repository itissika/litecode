import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { useSettingsStore } from "../../../stores/settingsStore";
import { FilesSection } from "./FilesSection";

vi.mock("../../../stores/treeStore", () => ({
  useTreeStore: {
    getState: () => ({
      refreshAll: vi.fn(async () => undefined),
    }),
  },
}));

const emptyLists = {
  files_exclude: [] as string[],
  search_exclude: [] as string[],
  watcher_exclude: [] as string[],
  code_index_extensions: [] as string[],
  git_ignore: true,
  explorer_git_ignore: false,
};

function bucket(patch: Record<string, unknown> = {}) {
  return {
    engines: null,
    excludes: { ...emptyLists, defaults: emptyLists },
    customTools: null,
    customSuites: null,
    mcpDefs: [],
    mcpRuntime: {},
    docClock: {},
    loading: false,
    error: null,
    ...patch,
  };
}

describe("FilesSection", () => {
  const saveExcludes = vi.fn(async () => undefined);

  beforeEach(() => {
    saveExcludes.mockClear();
    useSettingsStore.setState({
      byWorkspace: { "ws-a": bucket() },
      persistByDoc: {},
      saveExcludes,
    });
  });

  afterEach(() => {
    cleanup();
    vi.useRealTimers();
  });

  it("does not PUT excludes within 400ms of mount", async () => {
    vi.useFakeTimers();
    render(<FilesSection workspaceId="ws-a" />);
    await vi.advanceTimersByTimeAsync(400);
    expect(saveExcludes).not.toHaveBeenCalled();
  });

  it("PUTs after toggling an exclude flag, scoped to the workspace", async () => {
    vi.useFakeTimers();
    render(<FilesSection workspaceId="ws-a" />);
    fireEvent.click(
      screen.getByRole("checkbox", {
        name: /Honor \.gitignore in the explorer/i,
      }),
    );
    await vi.advanceTimersByTimeAsync(400);
    expect(saveExcludes).toHaveBeenCalledWith(
      expect.objectContaining({ explorer_git_ignore: true }),
      "ws-a",
    );
  });

  it("reads the workspace bucket, not another workspace's excludes", async () => {
    useSettingsStore.setState({
      byWorkspace: {
        "ws-a": bucket(),
        "ws-b": bucket({
          excludes: {
            ...emptyLists,
            explorer_git_ignore: true,
            defaults: emptyLists,
          },
        }),
      },
    });
    render(<FilesSection workspaceId="ws-a" />);
    const box = screen.getByRole("checkbox", {
      name: /Honor \.gitignore in the explorer/i,
    }) as HTMLInputElement;
    expect(box.checked).toBe(false);
  });
});
