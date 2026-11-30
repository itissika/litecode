import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { IDockviewPanelProps } from "dockview-react";

import { EMPTY_EDITOR_BUCKET, useEditorStore } from "../../stores/editorStore";
import { FALLBACK_WORKSPACE_BUCKET } from "../../stores/workspaceScope";
import { EditorTab } from "./EditorTab";

const PATH = "src/a.ts";

function panelProps(): IDockviewPanelProps<{ filePath: string }> {
  return {
    params: { filePath: PATH },
    api: { component: "editor", close: vi.fn() },
  } as unknown as IDockviewPanelProps<{ filePath: string }>;
}

afterEach(() => {
  cleanup();
  useEditorStore.setState({ byWorkspace: {} });
});

describe("EditorTab save button", () => {
  it("saves a dirty tab by path", () => {
    const save = vi.fn(async () => {});
    useEditorStore.setState({
      save,
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...EMPTY_EDITOR_BUCKET,
          tabs: [
            {
              path: PATH,
              content: "edited",
              savedContent: "",
              dirty: true,
              language: "typescript",
              loading: false,
              error: null,
              errorRetryable: false,
              kind: "text",
              diskRevision: 0,
            },
          ],
        },
      },
    });
    render(<EditorTab {...panelProps()} />);

    fireEvent.click(screen.getByRole("button", { name: "Save file" }));

    expect(save).toHaveBeenCalledWith(PATH);
  });

  it("stays out of the way for a clean tab", () => {
    useEditorStore.setState({
      byWorkspace: {
        [FALLBACK_WORKSPACE_BUCKET]: {
          ...EMPTY_EDITOR_BUCKET,
          tabs: [
            {
              path: PATH,
              content: "same",
              savedContent: "same",
              dirty: false,
              language: "typescript",
              loading: false,
              error: null,
              errorRetryable: false,
              kind: "text",
              diskRevision: 0,
            },
          ],
        },
      },
    });
    render(<EditorTab {...panelProps()} />);

    expect(screen.queryByRole("button", { name: "Save file" })).toBeNull();
  });
});


describe("EditorTab transient title", () => {
  function transientProps(transient: boolean) {
    const listeners: Array<(params: Record<string, unknown>) => void> = [];
    const props = {
      params: { filePath: PATH, transient },
      api: {
        component: "editor",
        close: vi.fn(),
        onDidParametersChange: (
          listener: (params: Record<string, unknown>) => void,
        ) => {
          listeners.push(listener);
          return { dispose: vi.fn() };
        },
      },
    } as unknown as IDockviewPanelProps<{ filePath: string; transient?: boolean }>;
    return { props, listeners };
  }

  it("italicizes the title of a transient tab", () => {
    render(<EditorTab {...transientProps(true).props} />);
    expect(screen.getByText("a.ts").classList.contains("italic")).toBe(true);
  });

  it("keeps the title upright for a pinned tab", () => {
    render(<EditorTab {...transientProps(false).props} />);
    expect(screen.getByText("a.ts").classList.contains("italic")).toBe(false);
  });

  it("follows a parameter change to pinned", () => {
    const { props, listeners } = transientProps(true);
    render(<EditorTab {...props} />);
    act(() => {
      for (const listener of listeners) {
        listener({ filePath: PATH, transient: false });
      }
    });
    expect(screen.getByText("a.ts").classList.contains("italic")).toBe(false);
  });

  it("pins the tab on double-click", () => {
    const pinEditor = vi.spyOn(useEditorStore.getState(), "pinEditor");
    render(<EditorTab {...transientProps(true).props} />);
    fireEvent.doubleClick(screen.getByText("a.ts").parentElement!);
    expect(pinEditor).toHaveBeenCalledWith(PATH, undefined);
    pinEditor.mockRestore();
  });
});

