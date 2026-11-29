import { Menu, Tray, nativeImage, type MenuItemConstructorOptions } from "electron";

export type AppTrayOptions = {
  iconPath: string;
  activeSessions: number;
  closeToTray: boolean;
  onShow(): void;
  onToggleCloseToTray(next: boolean): void;
  onQuit(): void;
};

export type AppTray = {
  tray: Tray;
  setActiveSessions(count: number): void;
  setCloseToTray(value: boolean): void;
  destroy(): void;
};

export type TrayCloseState = {
  /** The app is already quitting: nothing may block the close. */
  quitting: boolean;
  /** The tray was created; without it a close must quit as before. */
  trayReady: boolean;
  closeToTray: boolean;
  sessionsActive: boolean;
};

/** `ask-guard` = the existing close guard prompt (renderer dialog). */
export type TrayCloseAction = "hide-to-tray" | "close" | "ask-guard";

export function trayCloseAction(state: TrayCloseState): TrayCloseAction {
  if (state.quitting) return "close";
  if (state.trayReady && state.closeToTray) return "hide-to-tray";
  return state.sessionsActive ? "ask-guard" : "close";
}

/** Quitting with a running turn ends it: ask once. */
export function quitNeedsConfirm(state: {
  quitConfirmed: boolean;
  sessionsActive: boolean;
}): boolean {
  return state.sessionsActive && !state.quitConfirmed;
}

export function buildTrayTooltip(activeSessions: number): string {
  const count =
    Number.isFinite(activeSessions) && activeSessions > 0 ? Math.floor(activeSessions) : 0;
  if (count === 0) return "LiteCode";
  return `LiteCode — ${count} active session${count === 1 ? "" : "s"}`;
}

export const TRAY_MENU_LABELS = {
  show: "Show LiteCode",
  sessions: (count: number) => `Active sessions: ${count}`,
  closeToTray: "Close to tray",
  quit: "Quit",
} as const;

function trayIcon(iconPath: string) {
  const image = nativeImage.createFromPath(iconPath);
  return image.isEmpty() ? image : image.resize({ width: 16, height: 16 });
}

export function createAppTray(options: AppTrayOptions): AppTray {
  const tray = new Tray(trayIcon(options.iconPath));
  let sessions =
    Number.isFinite(options.activeSessions) && options.activeSessions > 0
      ? Math.floor(options.activeSessions)
      : 0;
  let closeToTray = options.closeToTray === true;
  let disposed = false;

  const render = () => {
    if (disposed) return;
    tray.setToolTip(buildTrayTooltip(sessions));
    const template: MenuItemConstructorOptions[] = [
      { label: TRAY_MENU_LABELS.show, click: () => options.onShow() },
      { label: TRAY_MENU_LABELS.sessions(sessions), enabled: false },
      { type: "separator" },
      {
        label: TRAY_MENU_LABELS.closeToTray,
        type: "checkbox",
        checked: closeToTray,
        click: (item) => {
          closeToTray = item.checked === true;
          options.onToggleCloseToTray(closeToTray);
          render();
        },
      },
      { label: TRAY_MENU_LABELS.quit, click: () => options.onQuit() },
    ];
    tray.setContextMenu(Menu.buildFromTemplate(template));
  };

  tray.on("click", () => options.onShow());
  render();

  return {
    tray,
    setActiveSessions(count: number) {
      sessions = Number.isFinite(count) && count > 0 ? Math.floor(count) : 0;
      render();
    },
    setCloseToTray(value: boolean) {
      closeToTray = value === true;
      render();
    },
    destroy() {
      if (disposed) return;
      disposed = true;
      try {
        tray.destroy();
      } catch {
        /* already gone */
      }
    },
  };
}
