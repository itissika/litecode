import { act, cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { IDockviewPanelProps } from "dockview-react";

import type { SessionInfo } from "../../api/types";
import { FALLBACK_WORKSPACE_BUCKET } from "../../stores/workspaceScope";
import { EMPTY_SESSION_BUCKET, useSessionStore } from "../../stores/sessionStore";
import { AgentTab } from "./AgentTab";

const ID = "abcdef12-3456-7890-abcd-ef1234567890";

function makeProps(title?: string) {
  let listener: ((event: { title: string }) => void) | null = null;
  const api = {
    id: `agent-${ID}`,
    title,
    close: vi.fn(),
    onDidTitleChange: vi.fn((cb: (event: { title: string }) => void) => {
      listener = cb;
      return { dispose: vi.fn() };
    }),
  };
  return {
    props: {
      params: { sessionId: ID },
      api,
    } as unknown as IDockviewPanelProps<{ sessionId?: string }>,
    emitTitle(next: string) {
      api.title = next;
      listener?.({ title: next });
    },
  };
}

function seedSession(patch: Partial<SessionInfo>): void {
  useSessionStore.setState({
    byWorkspace: {
      [FALLBACK_WORKSPACE_BUCKET]: {
        ...EMPTY_SESSION_BUCKET,
        sessions: [
          {
            id: ID,
            project: "/p",
            updated_at: 0,
            preview: "",
            running: false,
            turn: null,
            agent_id: "default",
            api_model_id: "m",
            ...patch,
          },
        ],
      },
    },
  });
}

afterEach(() => {
  cleanup();
  useSessionStore.setState({ byWorkspace: {} });
});

describe("AgentTab", () => {
  it("renders api.title as the single source of truth and updates on onDidTitleChange", () => {
    const { props, emitTitle } = makeProps("NEW");
    render(<AgentTab {...props} />);
    expect(screen.getByText("NEW")).toBeTruthy();

    act(() => {
      emitTitle("fix the tab title");
    });
    expect(screen.getByText("fix the tab title")).toBeTruthy();
    expect(screen.queryByText("NEW")).toBeNull();
  });

  it("falls back to api.id when api.title is empty", () => {
    const { props } = makeProps("");
    render(<AgentTab {...props} />);
    expect(screen.getByText(`agent-${ID}`)).toBeTruthy();
  });

  it("drives the status dot from sessionStore without recomputing the title", () => {
    seedSession({ preview: "store preview", running: true });
    const { props } = makeProps("canonical title");
    const { container } = render(<AgentTab {...props} />);

    expect(screen.getByText("canonical title")).toBeTruthy();
    expect(screen.queryByText("store preview")).toBeNull();
    expect(container.querySelector(".status-bar--running")).toBeTruthy();
  });
});
