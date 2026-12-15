import { describe, expect, it } from "vitest";

import {
  formatMemoryLabel,
  formatMemoryTitle,
  formatRssMb,
  memoryFromStats,
} from "./telemetryStore";

describe("formatRssMb", () => {
  it("formats kilobytes as compact megabytes", () => {
    expect(formatRssMb(43_264)).toBe("42.3M");
    expect(formatRssMb(1024)).toBe("1.0M");
    expect(formatRssMb(102_400)).toBe("100M");
  });
});

describe("memory breakdown labels", () => {
  it("formats compact RSS total in the status bar", () => {
    const label = formatMemoryLabel(
      memoryFromStats({
        rss_kb: 12_288,
        core_rss_kb: 12_288,
        embed_rss_kb: 0,
        lsp_rss_kb: 0,
        tools_rss_kb: 0,
        ts_ms: 1,
      }),
    );
    expect(label).toBe("RSS 12.0M");
  });

  it("formats large aggregate RSS total across all 4 tiers", () => {
    const label = formatMemoryLabel(
      memoryFromStats({
        rss_kb: 600_064,
        core_rss_kb: 12_288,
        embed_rss_kb: 520_192,
        lsp_rss_kb: 45_056,
        tools_rss_kb: 22_528,
        ts_ms: 1,
      }),
    );
    expect(label).toBe("RSS 586M");
  });

  it("title lists all 4 buckets (Core, Embed, LSP, Tools)", () => {
    const title = formatMemoryTitle(
      memoryFromStats({
        rss_kb: 600_064,
        core_rss_kb: 12_288,
        embed_rss_kb: 520_192,
        lsp_rss_kb: 45_056,
        tools_rss_kb: 22_528,
        ts_ms: 1,
      }),
    );
    expect(title).toContain("Total: 586M");
    expect(title).toContain("Core: 12.0M");
    expect(title).toContain("Embed: 508M");
    expect(title).toContain("LSP: 44.0M");
    expect(title).toContain("Tools: 22.0M");
  });
});