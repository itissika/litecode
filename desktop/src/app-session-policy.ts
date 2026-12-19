import fs from "node:fs";
import path from "node:path";

import { isLoopbackHttpUrl } from "./url-policy";

export function mediaAllowed(
  permissions: readonly string[],
  mediaTypes: readonly ("audio" | "video")[] | undefined,
): boolean {
  if (!mediaTypes || mediaTypes.length === 0) {
    return permissions.includes("microphone") || permissions.includes("camera");
  }
  return mediaTypes.every((type) =>
    type === "audio"
      ? permissions.includes("microphone")
      : permissions.includes("camera"),
  );
}

export function resolvePermissionOrigin(
  requestingOrigin: string | undefined,
  details: { requestingUrl?: unknown; securityOrigin?: unknown } | undefined,
  fallbackUrl: string,
): string {
  if (requestingOrigin) return requestingOrigin;
  if (typeof details?.requestingUrl === "string" && details.requestingUrl) {
    return details.requestingUrl;
  }
  if (typeof details?.securityOrigin === "string" && details.securityOrigin) {
    return details.securityOrigin;
  }
  return fallbackUrl;
}

export function appPermissionAllowed(
  permission: string,
  permissions: readonly string[],
  options?: {
    mediaTypes?: readonly ("audio" | "video")[];
    origin?: string;
  },
): boolean {
  if (permission === "media") {
    return mediaAllowed(permissions, options?.mediaTypes);
  }
  if (permission === "clipboard-sanitized-write") {
    return permissions.includes("clipboard-write");
  }
  if (permission === "fileSystem") {
    if (!permissions.includes("file-system")) return false;
    return !!options?.origin && isLoopbackHttpUrl(options.origin);
  }
  return permissions.includes(permission);
}

export function sanitizeAppDownloadDir(raw: unknown): string | undefined {
  if (typeof raw !== "string") return undefined;
  const trimmed = raw.trim();
  if (!trimmed || !path.isAbsolute(trimmed)) return undefined;
  try {
    if (!fs.statSync(trimmed).isDirectory()) return undefined;
    return trimmed;
  } catch {
    return undefined;
  }
}

export function defaultAppDownloadPath(
  downloadDir: string | undefined,
  filename: string,
): string | undefined {
  if (!downloadDir) return undefined;
  const safeName = path.basename(filename || "download");
  return path.join(downloadDir, safeName);
}
