import { apiFetch } from "./auth";

export type AcpPresetId = "agy" | "claude" | "codex" | "grok";

export interface AcpConfigOptionValue {
  value: string;
  label: string;
  description?: string | null;
}

export interface AcpConfigOption {
  id: string;
  name: string;
  category?: string | null;
  current_value: string;
  options: AcpConfigOptionValue[];
}

export interface AcpCliStatusItem {
  id: AcpPresetId;
  display_name: string;
  protocol_kind: string;
  default_command: string;
  enabled: boolean;
  installed: boolean;
  available: boolean;
  command_override?: string | null;
  resolved_path?: string | null;
  version?: string | null;
  error?: string | null;
  install_hint: string;
  login_hint: string;
}

export interface DaemonAcpStatus {
  inject_litecode_tools: boolean;
  claude_api_only?: boolean;
  clis: AcpCliStatusItem[];
}

export interface PutAcpConfigBody {
  inject_litecode_tools?: boolean;
  claude_api_only?: boolean;
  cli_id?: AcpPresetId;
  enabled?: boolean;
  command_override?: string;
}

interface ApiResponse<T> {
  ok: boolean;
  data?: T;
  error?: string;
}

const GLOBAL = { global: true } as const;

async function parseAcpResponse(res: Response): Promise<DaemonAcpStatus> {
  const text = await res.text();
  let json: ApiResponse<DaemonAcpStatus> | null = null;
  try {
    json = text ? (JSON.parse(text) as ApiResponse<DaemonAcpStatus>) : null;
  } catch {
    throw new Error(text || `ACP request failed (${res.status})`);
  }
  if (!res.ok || !json?.ok || !json.data) {
    throw new Error(json?.error || `ACP request failed (${res.status})`);
  }
  return json.data;
}

export async function getDaemonAcpStatus(): Promise<DaemonAcpStatus> {
  const res = await apiFetch("/api/daemon/acp", { method: "GET" }, GLOBAL);
  return parseAcpResponse(res);
}

export async function probeDaemonAcp(): Promise<DaemonAcpStatus> {
  const res = await apiFetch("/api/daemon/acp/probe", { method: "POST" }, GLOBAL);
  return parseAcpResponse(res);
}

export async function updateDaemonAcpConfig(
  body: PutAcpConfigBody,
): Promise<DaemonAcpStatus> {
  const res = await apiFetch(
    "/api/daemon/acp/config",
    {
      method: "PUT",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    },
    GLOBAL,
  );
  return parseAcpResponse(res);
}
