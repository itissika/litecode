import fs from "node:fs";
import path from "node:path";

import { app } from "electron";

export type TraySettings = { closeToTray: boolean };

/** Close-to-tray on by default: the daemon must survive an accidental close. */
export const DEFAULT_TRAY_SETTINGS: TraySettings = { closeToTray: true };

/** `dir` is for tests; production always uses userData. */
export function traySettingsFile(dir?: string): string {
  return path.join(dir ?? app.getPath("userData"), "desktop-settings.json");
}

export function readTraySettings(dir?: string): TraySettings {
  try {
    const raw = JSON.parse(fs.readFileSync(traySettingsFile(dir), "utf8")) as {
      closeToTray?: unknown;
    };
    return { closeToTray: typeof raw.closeToTray === "boolean" ? raw.closeToTray : true };
  } catch {
    return { ...DEFAULT_TRAY_SETTINGS };
  }
}

export function writeTraySettings(settings: TraySettings, dir?: string): TraySettings {
  const next: TraySettings = { closeToTray: settings.closeToTray !== false };
  const file = traySettingsFile(dir);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const temporary = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(temporary, `${JSON.stringify(next, null, 2)}\n`, "utf8");
  fs.renameSync(temporary, file);
  return next;
}
