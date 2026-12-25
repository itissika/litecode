import type { JSX } from "react";

import type { AcpPresetId } from "../api/acp";
import { OpenAILogo } from "./providerLogos/OpenAILogo";

/** Google Antigravity mark (inline currentColor SVG). */
function AgyLogo(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" className="h-full w-full" fill="currentColor" aria-hidden="true">
      <path d="M12 2.4c-.72 0-1.36.4-1.69 1.04L3.2 17.56c-.45.9.2 1.96 1.21 1.96h2.75c.6 0 1.15-.33 1.43-.86l1.73-3.28c.72-1.36 2.64-1.36 3.36 0l1.73 3.28c.28.53.83.86 1.43.86h2.75c1.01 0 1.66-1.06 1.21-1.96L13.69 3.44A1.9 1.9 0 0 0 12 2.4Zm0 4.55 2.46 4.78a4.72 4.72 0 0 0-4.92 0L12 6.95Z" />
    </svg>
  );
}

/** Anthropic / Claude official starburst mark (inline currentColor SVG). */
function ClaudeLogo(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" className="h-full w-full" fill="currentColor" aria-hidden="true">
      <path d="M12 1.75a1 1 0 0 1 1 1v6.02l4.26-4.26a1 1 0 1 1 1.41 1.41l-4.26 4.26h6.02a1 1 0 1 1 0 2h-6.02l4.26 4.26a1 1 0 0 1-1.41 1.41L13 13.59v6.02a1 1 0 1 1-2 0v-6.02l-4.26 4.26a1 1 0 1 1-1.41-1.41l4.26-4.26H3.57a1 1 0 1 1 0-2h6.02L5.33 5.92a1 1 0 0 1 1.41-1.41L11 8.77V2.75a1 1 0 0 1 1-1Z" />
    </svg>
  );
}

/** xAI / Grok orbital slash mark (inline currentColor SVG). */
function GrokLogo(): JSX.Element {
  return (
    <svg viewBox="0 0 24 24" className="h-full w-full" fill="currentColor" aria-hidden="true">
      <path d="M19.65 3.15a1 1 0 0 1 .2 1.4l-2.36 3.12A8.5 8.5 0 1 1 6.32 18.84l-1.97 2.61a1 1 0 1 1-1.6-1.2l2.14-2.83A8.5 8.5 0 0 1 17.4 6.26l.85-1.11a1 1 0 0 1 1.4-.2Zm-4.12 6.08-6.3 8.32a6.5 6.5 0 0 0 8.56-5.27 6.46 6.46 0 0 0-2.26-3.05Zm-1.25-1.08A6.5 6.5 0 0 0 6.1 15.6l8.18-7.45Z" />
    </svg>
  );
}

const ACP_CLI_META: Record<AcpPresetId, { label: string; Logo: () => JSX.Element }> = {
  agy: { label: "Antigravity", Logo: AgyLogo },
  claude: { label: "Claude Code", Logo: ClaudeLogo },
  codex: { label: "Codex", Logo: OpenAILogo },
  grok: { label: "Grok", Logo: GrokLogo },
};

export function acpPresetDisplayName(preset: string | null | undefined): string {
  if (!preset) return "LiteCode";
  const key = preset.toLowerCase() as AcpPresetId;
  return ACP_CLI_META[key]?.label ?? preset;
}

export function AcpCliLogo({
  preset,
  size = 12,
  className = "",
  title,
}: {
  preset?: string | null;
  size?: number;
  className?: string;
  title?: string;
}) {
  if (!preset) return null;
  const key = preset.toLowerCase() as AcpPresetId;
  const entry = ACP_CLI_META[key];
  if (!entry) return null;
  const { Logo, label } = entry;
  return (
    <span
      className={`inline-flex shrink-0 items-center justify-center ${className}`}
      style={{ width: size, height: size }}
      title={title ?? label}
      data-acp-logo={key}
    >
      <Logo />
    </span>
  );
}
