import { classifyFileModality, currentMediaPolicy, type MediaPolicy } from "../api/media";

/** Default longest side of a composer image after normalize, in pixels (mirrors ctx policy). */
export const IMAGE_LONG_SIDE = 1568;

/** JPEG quality for the browser pre-normalized asset. */
const JPEG_QUALITY = 0.85;

/** Default cap synced with ctx MediaPolicy.max_parts_per_request. */
export const MAX_COMPOSER_IMAGES = 16;

export function fittedSize(
  width: number,
  height: number,
  longSide = IMAGE_LONG_SIDE,
): { width: number; height: number } {
  const longest = Math.max(width, height, 1);
  if (longest <= longSide) {
    return {
      width: Math.max(1, Math.round(width)),
      height: Math.max(1, Math.round(height)),
    };
  }
  const scale = longSide / longest;
  return {
    width: Math.max(1, Math.round(width * scale)),
    height: Math.max(1, Math.round(height * scale)),
  };
}

/** Decode, shrink the long side to ctx policy bound, and re-encode as JPEG on a white background. */
export async function normalizeImage(
  file: Blob,
  longSide = currentMediaPolicy().image_max_long_edge || IMAGE_LONG_SIDE,
): Promise<Blob> {
  const bitmap = await createImageBitmap(file);
  try {
    const { width, height } = fittedSize(bitmap.width, bitmap.height, longSide);
    const canvas =
      typeof OffscreenCanvas !== "undefined"
        ? new OffscreenCanvas(width, height)
        : Object.assign(document.createElement("canvas"), { width, height });
    const context = canvas.getContext("2d");
    if (!context) throw new Error("Could not prepare the image");
    context.fillStyle = "#ffffff";
    context.fillRect(0, 0, width, height);
    context.drawImage(bitmap, 0, 0, width, height);
    if (canvas instanceof OffscreenCanvas) {
      return await canvas.convertToBlob({
        type: "image/jpeg",
        quality: JPEG_QUALITY,
      });
    }
    const blob = await new Promise<Blob | null>((resolve) => {
      canvas.toBlob(resolve, "image/jpeg", JPEG_QUALITY);
    });
    if (!blob) throw new Error("Could not prepare the image");
    return blob;
  } finally {
    bitmap.close();
  }
}

/** Supported media files (image/pdf/video/audio) on a paste or drop. */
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

/** Backwards-compatible alias for image-only callers/tests. */
export function clipboardImageFiles(data: DataTransfer | null): File[] {
  return clipboardMediaFiles(data);
}
