import { create } from "zustand";

import type { ConnectionState, ServerStats } from "../api/types";

export function formatRssMb(rssKb: number): string {
  const mb = rssKb / 1024;
  if (mb >= 100) {
    return `${Math.round(mb)}M`;
  }
  return `${mb.toFixed(1)}M`;
}

interface MemoryBreakdown {
  totalKb: number | null;
  coreKb: number | null;
  embedKb: number | null;
  lspKb: number | null;
  toolsKb: number | null;
}

export function memoryFromStats(stats: ServerStats): MemoryBreakdown {
  return {
    totalKb: stats.rss_kb,
    coreKb: stats.core_rss_kb ?? stats.rss_kb,
    embedKb: stats.embed_rss_kb ?? 0,
    lspKb: stats.lsp_rss_kb ?? 0,
    toolsKb: stats.tools_rss_kb ?? 0,
  };
}

export function formatMemoryLabel(memory: MemoryBreakdown): string {
  if (memory.totalKb == null) {
    return "RSS —";
  }
  const parts = [`${formatRssMb(memory.totalKb)} total`];
  if (memory.coreKb != null) {
    parts.push(`core ${formatRssMb(memory.coreKb)}`);
  }
  const embed = memory.embedKb ?? 0;
  const lsp = memory.lspKb ?? 0;
  const tools = memory.toolsKb ?? 0;
  if (embed > 0) {
    parts.push(`embed ${formatRssMb(embed)}`);
  }
  if (lsp > 0) {
    parts.push(`lsp ${formatRssMb(lsp)}`);
  }
  if (tools > 0) {
    parts.push(`tools ${formatRssMb(tools)}`);
  }
  return parts.join(" · ");
}

/** Aggregate daemon-tree RSS: daemon + shared engines + all workspace MCPs. */
export function formatMemoryTitle(memory: MemoryBreakdown): string {
  if (memory.totalKb == null) {
    return "Total resident memory (daemon & all workspaces)";
  }
  const core = memory.coreKb ?? 0;
  const embed = memory.embedKb ?? 0;
  const lsp = memory.lspKb ?? 0;
  const tools = memory.toolsKb ?? 0;
  return [
    `Total: ${formatRssMb(memory.totalKb)}`,
    `Core: ${formatRssMb(core)}`,
    `Embed: ${formatRssMb(embed)}`,
    `LSP: ${formatRssMb(lsp)}`,
    `Tools: ${formatRssMb(tools)}`,
  ].join("\n");
}

interface TelemetryStore {
  memory: MemoryBreakdown;
  onServerStats: (stats: ServerStats) => void;
  reset: () => void;
  onConnectionChange: (connection: ConnectionState) => void;
}

const emptyMemory: MemoryBreakdown = {
  totalKb: null,
  coreKb: null,
  embedKb: null,
  lspKb: null,
  toolsKb: null,
};

export const useTelemetryStore = create<TelemetryStore>((set) => ({
  memory: emptyMemory,

  onServerStats: (stats) => {
    set({ memory: memoryFromStats(stats) });
  },

  reset: () => {
    set({ memory: emptyMemory });
  },

  onConnectionChange: (connection) => {
    if (connection === "disconnected") {
      set({ memory: emptyMemory });
    }
  },
}));

