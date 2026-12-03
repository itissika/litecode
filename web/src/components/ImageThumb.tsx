import { useEffect, useState } from "react";

import { apiFetch } from "../api/auth";
import { parseMediaRef } from "../api/media";

const objectUrls = new Map<string, string>();
const inflight = new Map<string, Promise<string>>();

function mediaNameFromRef(mediaRef: string): string | null {
  const parsed = parseMediaRef(mediaRef);
  if (!parsed || parsed.scope !== "u") return null;
  return parsed.name;
}

function loadMedia(mediaRef: string): Promise<string> {
  const cached = objectUrls.get(mediaRef);
  if (cached) return Promise.resolve(cached);
  const pending = inflight.get(mediaRef);
  if (pending) return pending;
  const name = mediaNameFromRef(mediaRef);
  if (!name) return Promise.reject(new Error("invalid media ref"));
  const request = apiFetch(`/api/media/${name}`, { cache: "no-store" }).then(async (response) => {
    if (!response.ok) throw new Error(String(response.status));
    const blob = await response.blob();
    const url = URL.createObjectURL(blob);
    objectUrls.set(mediaRef, url);
    inflight.delete(mediaRef);
    return url;
  });
  inflight.set(mediaRef, request);
  request.catch(() => {
    inflight.delete(mediaRef);
  });
  return request;
}

function formatDuration(secs: number): string {
  const s = Math.max(1, Math.round(secs));
  const m = Math.floor(s / 60);
  const rem = s % 60;
  return m > 0 ? `${m}m${rem}s` : `${rem}s`;
}

/**
 * Thumbnail of a stored user attachment (image thumbnail or compact PDF/video/audio pill).
 */
export function ImageThumb({
  mediaRef,
  masked = false,
  onRemove,
}: {
  mediaRef: string;
  masked?: boolean;
  onRemove?: () => void;
}) {
  const parsed = parseMediaRef(mediaRef);
  const isImage = !parsed || parsed.kind === "image";

  const [url, setUrl] = useState<string | null>(
    () => (isImage ? objectUrls.get(mediaRef) ?? null : null),
  );
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    if (!isImage) return;
    const cached = objectUrls.get(mediaRef);
    if (cached) {
      setUrl(cached);
      setFailed(false);
      return;
    }
    let cancelled = false;
    setUrl(null);
    setFailed(false);
    loadMedia(mediaRef).then(
      (next) => {
        if (!cancelled) setUrl(next);
      },
      () => {
        if (!cancelled) setFailed(true);
      },
    );
    return () => {
      cancelled = true;
    };
  }, [mediaRef, isImage]);

  if (!isImage && parsed) {
    const badge = parsed.kind.toUpperCase();
    const title = parsed.filename || parsed.name;
    const detail =
      parsed.kind === "pdf" && parsed.pageCount
        ? `${parsed.pageCount}p`
        : parsed.durationSecs
          ? formatDuration(parsed.durationSecs)
          : parsed.byteLen
            ? `${(parsed.byteLen / (1024 * 1024)).toFixed(1)}MB`
            : "";
    return (
      <span className="relative inline-flex max-w-[220px] items-center gap-1.5 rounded-md border border-(--_dk-line) bg-(--_dk-root) px-2 py-1 text-xs text-(--_dk-text-primary)">
        <span className="rounded bg-(--_dk-editor) px-1 py-0.5 text-[10px] font-semibold text-(--_dk-text-muted)">
          {badge}
        </span>
        <span className="truncate" title={title}>
          {title}
        </span>
        {detail ? (
          <span className="shrink-0 text-[10px] text-(--_dk-text-muted)">{detail}</span>
        ) : null}
        {masked ? (
          <span className="absolute inset-0 flex items-center justify-center rounded-md bg-black/55 text-[11px] text-white">
            Unsupported
          </span>
        ) : null}
        {onRemove ? (
          <button
            type="button"
            aria-label="Remove attachment"
            onClick={onRemove}
            className="ml-0.5 flex h-4 w-4 shrink-0 items-center justify-center rounded-sm bg-black/45 text-[10px] leading-none text-white"
          >
            ×
          </button>
        ) : null}
      </span>
    );
  }

  return (
    <span className="relative inline-flex max-h-[120px] max-w-[160px] items-center justify-center overflow-hidden rounded-md border border-(--_dk-line) bg-(--_dk-root)">
      {failed || !url ? (
        <span
          aria-label={failed ? "Image unavailable" : "Loading image"}
          className="flex h-[72px] w-[96px] items-center justify-center text-lg text-(--_dk-text-disabled)"
        >
          {failed ? "×" : ""}
        </span>
      ) : (
        <img
          src={url}
          alt=""
          onError={() => setFailed(true)}
          className="max-h-[120px] max-w-[160px] object-contain"
        />
      )}
      {masked ? (
        <span className="absolute inset-0 flex items-center justify-center bg-black/55 text-[11px] text-white">
          Unsupported
        </span>
      ) : null}
      {onRemove ? (
        <button
          type="button"
          aria-label="Remove image"
          onClick={onRemove}
          className="absolute top-0.5 right-0.5 flex h-4 w-4 items-center justify-center rounded-sm bg-black/55 text-[10px] leading-none text-white"
        >
          ×
        </button>
      ) : null}
    </span>
  );
}
