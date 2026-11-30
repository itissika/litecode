import { act, cleanup, fireEvent, render, waitFor } from "@testing-library/react";
import { DockviewReact, type DockviewApi, type IDockviewPanelProps } from "dockview-react";
import { afterEach, beforeAll, describe, expect, it } from "vitest";

import { EditorTab } from "../tabs/EditorTab";
import { openPanel, pinPanel } from "./commands";
import { bindDockview } from "./host";
import { isTransientPanel } from "./queries";

function Blank(props: IDockviewPanelProps) {
  return <div data-content={props.api.id} />;
}

function titleOf(container: HTMLElement, name: string): HTMLElement | undefined {
  return Array.from(container.querySelectorAll<HTMLElement>("span")).find(
    (span) => span.textContent === name && span.className.includes("truncate"),
  );
}

async function mountDock(): Promise<{ dock: DockviewApi; container: HTMLElement }> {
  let ready: DockviewApi | null = null;
  const { container } = render(
    <div style={{ width: 900, height: 600 }}>
      <DockviewReact
        components={{ editor: Blank }}
        tabComponents={{ editor: EditorTab }}
        onReady={(event) => {
          ready = event.api;
        }}
      />
    </div>,
  );
  await waitFor(() => expect(ready).not.toBeNull());
  const dock = ready as unknown as DockviewApi;
  dock.layout(900, 600);
  bindDockview(dock);
  return { dock, container };
}

function openEditor(dock: DockviewApi, path: string, transient: boolean): void {
  openPanel(
    { id: path, component: "editor", tabComponent: "editor", title: path, params: { filePath: path }, transient },
    dock,
  );
}

beforeAll(() => {
  if (!("ResizeObserver" in globalThis)) {
    globalThis.ResizeObserver = class {
      observe() {}
      unobserve() {}
      disconnect() {}
    } as unknown as typeof ResizeObserver;
  }
});

afterEach(() => {
  cleanup();
  bindDockview(null);
});

describe("transient tabs in a real dock", () => {
  it("a new transient file replaces the previous one in the same group", async () => {
    const { dock } = await mountDock();
    openEditor(dock, "a.ts", true);
    const groupId = dock.getPanel("a.ts")!.group.api.id;
    openEditor(dock, "b.ts", true);
    expect(dock.panels.map((panel) => panel.id)).toEqual(["b.ts"]);
    expect(dock.getPanel("b.ts")!.group.api.id).toBe(groupId);
    expect(dock.groups).toHaveLength(1);
  });

  it("a pinned file keeps its tab when a transient file opens", async () => {
    const { dock } = await mountDock();
    openEditor(dock, "a.ts", true);
    act(() => {
      pinPanel("a.ts");
    });
    openEditor(dock, "b.ts", true);
    expect(dock.panels.map((panel) => panel.id).sort()).toEqual(["a.ts", "b.ts"]);
  });

  it("double-clicking the tab pins it", async () => {
    const { dock, container } = await mountDock();
    openEditor(dock, "a.ts", true);
    const title = await waitFor(() => {
      const found = titleOf(container, "a.ts");
      expect(found).toBeDefined();
      return found!;
    });
    expect(title.classList.contains("italic")).toBe(true);
    act(() => {
      fireEvent.doubleClick(title);
    });
    expect(titleOf(container, "a.ts")?.classList.contains("italic")).toBe(false);
    expect(isTransientPanel("a.ts")).toBe(false);
  });
});
