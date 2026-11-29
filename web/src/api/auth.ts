/** Host-injected or dev-only auth token for local serve. Never a user settings field. */

// Single source: desktop/src/bridge-contract.ts (type-only; no runtime import).
import type {
  ComponentProgressEvent,
  LitecodeDesktopBridge,
} from "../../../desktop/src/bridge-contract";

export type { ComponentProgressEvent, LitecodeDesktopBridge };

declare global {
  interface Window {
    litecode?: LitecodeDesktopBridge;
  }
}

/** Read `?token=` from the page URL (browser handshake links from serve_win.ps1). */
export function tokenFromPageUrl(
  search: string = typeof window !== "undefined" ? window.location.search : "",
): string | undefined {
  try {
    const token = new URLSearchParams(search).get("token");
    if (typeof token === "string" && token.length > 0) {
      return token;
    }
  } catch {
    // ignore malformed search
  }
  return undefined;
}

/**
 * Resolve the process auth token without user input.
 * Priority: Electron preload bridge → page `?token=` → Vite dev env.
 */
export function getAuthToken(): string | undefined {
  const fromHost = window.litecode?.getAuthToken?.();
  if (typeof fromHost === "string" && fromHost.length > 0) {
    return fromHost;
  }
  const fromUrl = tokenFromPageUrl();
  if (fromUrl) {
    return fromUrl;
  }
  const fromEnv = import.meta.env.VITE_AUTH_TOKEN;
  if (typeof fromEnv === "string" && fromEnv.length > 0) {
    return fromEnv;
  }
  return undefined;
}

/** Ambient workspace for `/api/{workspace,apps,settings,media}/*` routing. */
let activeWorkspaceId: string | undefined;

/** Point HTTP requests at the active workspace; `undefined` when none is mounted yet. */
export function setActiveWorkspaceId(id?: string): void {
  activeWorkspaceId = id && id.length > 0 ? id : undefined;
}

export function getActiveWorkspaceId(): string | undefined {
  return activeWorkspaceId;
}

export interface ApiFetchOptions {
  /** Opt out of `X-Workspace-Id` for daemon-global routes. */
  global?: boolean;
  /** Explicit route; wins over the ambient workspace. */
  workspaceId?: string;
}

/** Merge auth + workspace routing headers (caller-supplied headers win). */
function withAuthHeaders(init?: HeadersInit, opts?: ApiFetchOptions): Headers {
  const headers = new Headers(init);
  const token = getAuthToken();
  if (token && !headers.has("Authorization")) {
    headers.set("Authorization", `Bearer ${token}`);
  }
  if (opts?.global) return headers;
  const explicit = opts?.workspaceId;
  if (explicit) {
    headers.set("X-Workspace-Id", explicit);
    return headers;
  }
  const wsId = activeWorkspaceId;
  if (wsId && !headers.has("X-Workspace-Id")) {
    headers.set("X-Workspace-Id", wsId);
  }
  return headers;
}

/**
 * `opts.global` opts out of `X-Workspace-Id`; `opts.workspaceId` routes one
 * call at an explicit workspace (a background panel never trusts the ambient id).
 */
export async function apiFetch(
  input: RequestInfo | URL,
  init?: RequestInit,
  opts?: ApiFetchOptions,
): Promise<Response> {
  const headers = withAuthHeaders(init?.headers, opts);
  return fetch(input, { ...init, headers });
}
