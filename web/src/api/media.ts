import { apiFetch } from "./auth";

export type MediaKind = "image" | "pdf" | "video" | "audio";

export interface ModalityLimits {
  max_input_bytes: number;
  mime_types: string[];
  extensions: string[];
}

export interface MediaPolicy {
  max_parts_per_request: number;
  image_max_long_edge: number;
  image_jpeg_quality: number;
  image_max_wire_raw_bytes: number;
  image_passthrough_bytes: number;
  pdf_max_pages: number;
  user_media_disk_cap_bytes: number;
  image: ModalityLimits;
  pdf: ModalityLimits;
  video: ModalityLimits;
  audio: ModalityLimits;
}

const MB = 1024 * 1024;

export const DEFAULT_MEDIA_POLICY: MediaPolicy = {
  max_parts_per_request: 16,
  image_max_long_edge: 1568,
  image_jpeg_quality: 85,
  image_max_wire_raw_bytes: 3_500_000,
  image_passthrough_bytes: 1_500_000,
  pdf_max_pages: 100,
  user_media_disk_cap_bytes: 100 * MB,
  image: {
    max_input_bytes: 25 * MB,
    mime_types: [
      "image/png",
      "image/jpeg",
      "image/webp",
      "image/gif",
      "image/bmp",
      "image/tiff",
    ],
    extensions: ["png", "jpg", "jpeg", "webp", "gif", "bmp", "tif", "tiff"],
  },
  pdf: {
    max_input_bytes: 18 * MB,
    mime_types: ["application/pdf"],
    extensions: ["pdf"],
  },
  video: {
    max_input_bytes: 18 * MB,
    mime_types: ["video/mp4", "video/webm", "video/quicktime", "video/x-matroska"],
    extensions: ["mp4", "webm", "mov", "mkv"],
  },
  audio: {
    max_input_bytes: 18 * MB,
    mime_types: [
      "audio/mpeg",
      "audio/wav",
      "audio/ogg",
      "audio/flac",
      "audio/mp4",
      "audio/webm",
    ],
    extensions: ["mp3", "wav", "ogg", "flac", "m4a", "weba"],
  },
};

let cachedPolicy: MediaPolicy | null = null;
let policyInflight: Promise<MediaPolicy> | null = null;

/** Fetch ctx MediaPolicy SSOT from `/api/media/policy` (cached per session). */
export function fetchMediaPolicy(): Promise<MediaPolicy> {
  if (cachedPolicy) return Promise.resolve(cachedPolicy);
  if (policyInflight) return policyInflight;
  policyInflight = apiFetch("/api/media/policy")
    .then(async (response) => {
      if (!response.ok) return DEFAULT_MEDIA_POLICY;
      const body = (await response.json().catch(() => null)) as MediaPolicy | null;
      if (body && typeof body.max_parts_per_request === "number") {
        cachedPolicy = body;
        return body;
      }
      return DEFAULT_MEDIA_POLICY;
    })
    .catch(() => DEFAULT_MEDIA_POLICY)
    .finally(() => {
      policyInflight = null;
    });
  return policyInflight;
}

export function currentMediaPolicy(): MediaPolicy {
  return cachedPolicy ?? DEFAULT_MEDIA_POLICY;
}

export interface UploadedMedia {
  ref: string;
  kind: MediaKind;
  mime: string;
  byte_len: number;
  width?: number;
  height?: number;
  page_count?: number;
  duration_secs?: number;
  estimated_tokens: number;
  filename?: string;
}

export interface ParsedMediaRef {
  scope: "u" | "t";
  name: string;
  ext: string;
  kind: MediaKind;
  byteLen?: number;
  width?: number;
  height?: number;
  pageCount?: number;
  durationSecs?: number;
  estimatedTokens?: number;
  filename?: string;
}

const USER_MEDIA_NAME =
  /^[0-9a-f]{64}\.(?:jpg|png|webp|gif|pdf|mp4|webm|mov|mkv|mp3|wav|ogg|flac|m4a|weba)$/;

function kindFromExt(ext: string): MediaKind {
  if (ext === "pdf") return "pdf";
  if (ext === "mp4" || ext === "webm" || ext === "mov" || ext === "mkv") return "video";
  if (ext === "mp3" || ext === "wav" || ext === "ogg" || ext === "flac" || ext === "m4a" || ext === "weba") {
    return "audio";
  }
  return "image";
}

export function parseMediaRef(mediaRef: string): ParsedMediaRef | null {
  if (!mediaRef.startsWith("litecode-media:")) return null;
  const rest = mediaRef.slice("litecode-media:".length);
  const qIdx = rest.indexOf("?");
  const path = qIdx >= 0 ? rest.slice(0, qIdx) : rest;
  const query = qIdx >= 0 ? rest.slice(qIdx + 1) : "";

  let scope: "u" | "t" = "u";
  let name = path;
  if (path.startsWith("u/")) {
    scope = "u";
    name = path.slice(2);
  } else if (path.startsWith("t/")) {
    scope = "t";
    name = path.slice(2);
  }
  if (scope === "u" && !USER_MEDIA_NAME.test(name)) return null;
  const dot = name.lastIndexOf(".");
  if (dot < 0) return null;
  const ext = name.slice(dot + 1).toLowerCase();
  let kind: MediaKind = kindFromExt(ext);
  let byteLen: number | undefined;
  let width: number | undefined;
  let height: number | undefined;
  let pageCount: number | undefined;
  let durationSecs: number | undefined;
  let estimatedTokens: number | undefined;
  let filename: string | undefined;

  if (query) {
    const params = new URLSearchParams(query);
    const k = params.get("k");
    if (k === "image" || k === "pdf" || k === "video" || k === "audio") kind = k;
    const b = Number(params.get("b"));
    if (Number.isFinite(b) && b > 0) byteLen = b;
    const w = Number(params.get("w"));
    if (Number.isFinite(w) && w > 0) width = w;
    const h = Number(params.get("h"));
    if (Number.isFinite(h) && h > 0) height = h;
    const p = Number(params.get("p"));
    if (Number.isFinite(p) && p > 0) pageCount = p;
    const d = Number(params.get("d"));
    if (Number.isFinite(d) && d > 0) durationSecs = d / 1000;
    const t = Number(params.get("t"));
    if (Number.isFinite(t) && t > 0) estimatedTokens = t;
    const n = params.get("n");
    if (n) filename = n;
  }

  return {
    scope,
    name,
    ext,
    kind,
    byteLen,
    width,
    height,
    pageCount,
    durationSecs,
    estimatedTokens,
    filename,
  };
}

export function classifyFileModality(file: File, policy: MediaPolicy): MediaKind | null {
  const mime = (file.type || "").toLowerCase().trim();
  const ext = (file.name.split(".").pop() || "").toLowerCase();
  const order: MediaKind[] = ["image", "pdf", "video", "audio"];
  for (const kind of order) {
    const limits = policy[kind];
    if (mime && limits.mime_types.includes(mime)) return kind;
    if (ext && limits.extensions.includes(ext)) return kind;
  }
  return null;
}

/** Validate a user file against ctx MediaPolicy before uploading (rejects e.g. 500MB video immediately). */
export function validateFileAgainstPolicy(
  file: File,
  policy: MediaPolicy,
): { ok: true; kind: MediaKind } | { ok: false; error: string } {
  const kind = classifyFileModality(file, policy);
  if (!kind) {
    return { ok: false, error: `Unsupported media format (${file.name || file.type || "file"})` };
  }
  if (file.size <= 0) {
    return { ok: false, error: `Empty ${kind} file` };
  }
  const maxBytes = policy[kind].max_input_bytes;
  if (file.size > maxBytes) {
    const sizeMb = (file.size / MB).toFixed(1);
    const maxMb = Math.round(maxBytes / MB);
    return {
      ok: false,
      error: `${kind.toUpperCase()} "${file.name || "attachment"}" is ${sizeMb} MB (ctx limit: ${maxMb} MB)`,
    };
  }
  return { ok: true, kind };
}

/** Upload user media through the unified ctx normalizer (`POST /api/media`). */
export async function uploadMedia(
  blob: Blob,
  filename?: string,
  workspaceId?: string,
): Promise<UploadedMedia> {
  const headers: Record<string, string> = {
    "Content-Type": blob.type || "application/octet-stream",
  };
  if (filename) {
    headers["X-LiteCode-Filename"] = encodeURIComponent(filename);
  }
  const response = await apiFetch(
    "/api/media",
    {
      method: "POST",
      headers,
      body: blob,
    },
    workspaceId ? { workspaceId } : undefined,
  );
  const body = (await response.json().catch(() => null)) as
    | (UploadedMedia & { ok?: boolean; error?: string })
    | null;
  if (!response.ok || !body?.ref) {
    throw new Error(body?.error || "Could not upload media");
  }
  return {
    ref: body.ref,
    kind: body.kind ?? "image",
    mime: body.mime,
    byte_len: body.byte_len ?? blob.size,
    width: body.width,
    height: body.height,
    page_count: body.page_count,
    duration_secs: body.duration_secs,
    estimated_tokens: body.estimated_tokens ?? 0,
    filename: body.filename ?? filename,
  };
}

/** Supported media files (image/pdf/video/audio) from a clipboard paste. */
export function clipboardMediaFiles(
  data: DataTransfer | null,
  policy: MediaPolicy = currentMediaPolicy(),
): File[] {
  if (!data) return [];
  const files: File[] = [];
  for (const item of data.items) {
    if (item.kind === "file") {
      const file = item.getAsFile();
      if (file && classifyFileModality(file, policy) !== null) {
        files.push(file);
      }
    }
  }
  if (files.length === 0) {
    for (const file of data.files) {
      if (classifyFileModality(file, policy) !== null) {
        files.push(file);
      }
    }
  }
  return files;
}
