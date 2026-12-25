import { fireEvent, render, screen } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import type { SessionInfo } from "../api/types";
import type { DaemonAcpStatus } from "../api/acp";
import { useAcpStore } from "../stores/acpStore";
import { useSessionStore } from "../stores/sessionStore";
import { useWorkspaceStore } from "../stores/workspaceStore";
import { SessionItem } from "./SessionItem";
import { WorkspaceList } from "./WorkspaceList";
import { CliSection } from "../dockview/panels/settings/CliSection";

const MOCK_STATUS: DaemonAcpStatus = {
  inject_litecode_tools: true,
  claude_api_only: false,
  clis: [
    {
      id: "agy",
      display_name: "Antigravity",
      protocol_kind: "native_acp",
      default_command: "agy",
      enabled: true,
      installed: true,
      available: true,
      resolved_path: "/usr/local/bin/agy",
      version: "1.6.2",
      install_hint: "https://antigravity.google/docs/cli",
      login_hint: "agy login",
    },
    {
      id: "claude",
      display_name: "Claude Code",
      protocol_kind: "official_acp_bridge",
      default_command: "claude-agent-acp",
      enabled: true,
      installed: false,
      available: false,
      install_hint: "npm i -g @agentclientprotocol/claude-agent-acp",
      login_hint: "claude auth login",
    },
    {
      id: "codex",
      display_name: "Codex",
      protocol_kind: "official_acp_bridge",
      default_command: "codex-acp",
      enabled: true,
      installed: true,
      available: true,
      resolved_path: "/usr/local/bin/codex-acp",
      version: "2.18.0",
      install_hint: "npm i -g @agentclientprotocol/codex-acp",
      login_hint: "codex login",
    },
    {
      id: "grok",
      display_name: "Grok",
      protocol_kind: "native_acp",
      default_command: "grok",
      enabled: true,
      installed: false,
      available: false,
      install_hint: "npm i -g @xai-official/grok",
      login_hint: "grok login",
    },
  ],
};

function makeSession(overrides: Partial<SessionInfo> = {}): SessionInfo {
  return {
    id: "sess-1",
    project: "/repo",
    updated_at: Date.now(),
    preview: "Test session",
    running: false,
    turn: null,
    agent_id: "default",
    api_model_id: "",
    ...overrides,
  };
}

describe("ACP CLI UI integration", () => {
  beforeEach(() => {
    useAcpStore.setState({
      status: MOCK_STATUS,
      loading: false,
      probing: false,
      saving: false,
      error: null,
      load: vi.fn().mockResolvedValue(undefined),
      probe: vi.fn().mockResolvedValue(undefined),
      updateConfig: vi.fn().mockResolvedValue(undefined),
    });
  });

  it("renders official SVG icon to the right of ACP session title and omits for Native", () => {
    const { container, rerender } = render(
      <SessionItem
        session={makeSession({ id: "s-acp", acp_preset: "agy", preview: "Fix auth" })}
        now={Date.now()}
        onOpen={() => {}}
        onDelete={() => {}}
      />,
    );
    expect(container.querySelector('[data-acp-logo="agy"]')).not.toBeNull();
    expect(container.querySelector('[data-session-acp="agy"]')).not.toBeNull();

    rerender(
      <SessionItem
        session={makeSession({ id: "s-native", acp_preset: null, preview: "Native chat" })}
        now={Date.now()}
        onOpen={() => {}}
        onDelete={() => {}}
      />,
    );
    expect(container.querySelector("[data-acp-logo]")).toBeNull();
  });

  it("shows available CLIs when hovering '+' and creates ACP session on click", async () => {
    const newSessionSpy = vi.fn();
    useSessionStore.setState({ newSession: newSessionSpy });
    useWorkspaceStore.setState({
      workspaces: [
        {
          workspace_id: "ws-1",
          root: "/repo",
          display_name: "repo",
          last_opened_at: Date.now(),
          pinned: false,
          sort_index: 0,
          mounted: true,
          active_turns: false,
          is_default: true,
        },
      ],
      activeWorkspaceId: "ws-1",
    });

    render(<WorkspaceList />);
    const plusBtn = screen.getByRole("button", { name: /new session|新建会话/i });

    // Direct click creates Native session (acpPreset null)
    fireEvent.click(plusBtn);
    await vi.waitFor(() => {
      expect(newSessionSpy).toHaveBeenCalledWith("ws-1", undefined, null);
    });

    // Hover opens available CLIs menu (Antigravity + Codex, not uninstalled Claude/Grok)
    fireEvent.mouseEnter(plusBtn.parentElement!);
    expect(screen.getByTestId("new-session-cli-agy")).toBeTruthy();
    expect(screen.getByTestId("new-session-cli-codex")).toBeTruthy();
    expect(screen.queryByTestId("new-session-cli-claude")).toBeNull();

    fireEvent.click(screen.getByTestId("new-session-cli-agy"));
    await vi.waitFor(() => {
      expect(newSessionSpy).toHaveBeenCalledWith("ws-1", undefined, "agy");
    });
  });

  it("renders all 4 official CLIs in Settings CliSection", () => {
    render(<CliSection />);
    expect(screen.getByTestId("acp-cli-card-agy")).toBeTruthy();
    expect(screen.getByTestId("acp-cli-card-claude")).toBeTruthy();
    expect(screen.getByTestId("acp-cli-card-codex")).toBeTruthy();
    expect(screen.getByTestId("acp-cli-card-grok")).toBeTruthy();
  });
});
