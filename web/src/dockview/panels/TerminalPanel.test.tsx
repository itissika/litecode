import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { IDockviewPanelProps } from "dockview-react";

// The real instance owns an xterm + a websocket pty; the sidebar contract is
// what this file checks.
vi.mock("./terminal/TerminalInstance", () => ({
  TerminalInstance: ({ tabKey }: { tabKey: string }) => (
    <div data-testid={`terminal-instance-${tabKey}`} />
  ),
}));

import { useTerminalTabs, type TerminalTab } from "../../lib/litecodeTerminal";
import { TerminalPanel } from "./TerminalPanel";

const WIDTH_KEY = "litecode-terminal-sidebar-width";

function panelProps(collapsed = false): IDockviewPanelProps {
  return {
    params: {},
    api: {
      group: {
        api: {
          isCollapsed: () => collapsed,
          onDidCollapsedChange: () => ({ dispose: () => {} }),
        },
      },
    },
  } as unknown as IDockviewPanelProps;
}

function seedTabs(tabs: TerminalTab[], activeKey: string) {
  useTerminalTabs.setState({
    byWorkspace: { __default__: { tabs, activeKey } },
    tabs,
    activeKey,
  });
}

beforeEach(() => {
  localStorage.clear();
  useTerminalTabs.setState({ byWorkspace: {}, tabs: [], activeKey: null });
});

afterEach(() => {
  cleanup();
  useTerminalTabs.setState({ byWorkspace: {}, tabs: [], activeKey: null });
});

describe("TerminalPanel sidebar", () => {
  it("names a tab by its shell until a command runs, and drops the index number", () => {
    seedTabs([{ key: "t1", title: "Terminal 1", shell: "bash" }], "t1");

    render(<TerminalPanel {...panelProps()} />);

    expect(screen.getByText("bash")).toBeTruthy();
    expect(screen.queryByText("1")).toBeNull();
    expect(screen.getByTestId("terminal-instance-t1")).toBeTruthy();
  });

  it("swaps the shell for the last command summary once one ran", () => {
    seedTabs(
      [
        {
          key: "t1",
          title: "Terminal 1",
          shell: "powershell",
          lastCommand: "npm run dev",
        },
      ],
      "t1",
    );

    render(<TerminalPanel {...panelProps()} />);

    expect(screen.getByText("npm run dev")).toBeTruthy();
    expect(screen.queryByText("powershell")).toBeNull();
  });

  it("resizes the sidebar by dragging the seam, with a clamp", () => {
    seedTabs([{ key: "t1", title: "Terminal 1", shell: "bash" }], "t1");

    render(<TerminalPanel {...panelProps()} />);

    const handle = screen.getByTestId("terminal-sidebar-resize");
    const sidebar = screen.getByTestId("terminal-sidebar");
    expect(sidebar.style.width).toBe("160px");

    // Dragging left widens it.
    fireEvent.pointerDown(handle, { pointerId: 1, clientX: 300 });
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 260 });
    expect(sidebar.style.width).toBe("200px");

    // Beyond the ceiling it stops at the cap.
    fireEvent.pointerMove(handle, { pointerId: 1, clientX: 0 });
    expect(sidebar.style.width).toBe("420px");

    fireEvent.pointerUp(handle, { pointerId: 1, clientX: 0 });
    expect(localStorage.getItem(WIDTH_KEY)).toBe("420");

    // The next mount comes back at the persisted width.
    cleanup();
    render(<TerminalPanel {...panelProps()} />);
    expect(screen.getByTestId("terminal-sidebar").style.width).toBe("420px");
  });

  it("hides the panel root when collapsed and never sets explicit visibility: visible", () => {
    seedTabs(
      [
        { key: "t1", title: "Terminal 1", shell: "bash" },
        { key: "t2", title: "Terminal 2", shell: "zsh" },
      ],
      "t1",
    );

    const { container, rerender } = render(<TerminalPanel {...panelProps(false)} />);
    const root = container.firstElementChild as HTMLElement;
    expect(root.className).not.toContain("hidden");

    const activeWrapper = screen.getByTestId("terminal-instance-t1").parentElement as HTMLElement;
    const idleWrapper = screen.getByTestId("terminal-instance-t2").parentElement as HTMLElement;
    expect(activeWrapper.style.visibility).toBe("");
    expect(idleWrapper.style.visibility).toBe("hidden");

    rerender(<TerminalPanel {...panelProps(true)} />);
    expect(root.className).toContain("hidden");
  });
});
