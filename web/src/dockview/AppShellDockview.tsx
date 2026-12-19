import { lazy, Suspense, useEffect, useState, useCallback, useMemo } from "react";

import { ShellRail } from "./shell/ShellRail";
import { WorkspaceStage } from "./shell/WorkspaceStage";
import { TitleBar } from "./shell/TitleBar";
import { StatusBar } from "../components/StatusBar";
import { FloatingDialog } from "./components/FloatingDialog";
import { dockviewThemeForApp } from "../theme/dockview/adapter";
import {
  getTheme,
  setTheme,
  THEME_CHANGE_EVENT,
  type ThemeName,
} from "../lib/theme";
import { useSettingsStore } from "../stores/settingsStore";
import { AboutContent } from "./panels/AboutPanel";
import { Logo } from "../components/Logo";
import { foreignDropIntent, previewForeignDrop } from "../lib/externalDrop";
import { installNativeViewOcclusion } from "../lib/nativeViewOcclusion";
import "../lib/litecodeTerminal";

const LazySettingsDialog = lazy(() => import("./panels/SettingsDialog").then((m) => ({ default: m.SettingsDialog })));

function readSessionMode(): "local" | "remote" {
  return window.litecode?.getSessionMode?.() === "remote" ? "remote" : "local";
}

function readRemoteLabel(): string | null {
  return window.litecode?.getRemoteLabel?.() ?? null;
}

export function AppShellDockview() {
  const [dialogVisible, setDialogVisible] = useState(false);
  const [aboutReplay, setAboutReplay] = useState(0);
  const [sessionMode] = useState<"local" | "remote">(readSessionMode);
  const [remoteLabel] = useState<string | null>(readRemoteLabel);
  const [appTheme, setAppTheme] = useState<ThemeName>(() => getTheme());
  const dockviewTheme = useMemo(
    () => dockviewThemeForApp(appTheme),
    [appTheme],
  );

  const openSettings = useSettingsStore((s) => s.openSettings);
  const settingsOpen = useSettingsStore((s) => s.open);

  useEffect(() => installNativeViewOcclusion(), []);

  useEffect(() => {
    const onTheme = (e: Event) => {
      const name = (e as CustomEvent<string>).detail;
      setAppTheme(name === "light" ? "light" : "default");
    };
    window.addEventListener(THEME_CHANGE_EVENT, onTheme);
    return () => window.removeEventListener(THEME_CHANGE_EVENT, onTheme);
  }, []);

  const handleMenuAction = useCallback(
    (item: string) => {
      if (item === "Remote Window") {
        void window.litecode?.openRemoteWindow?.();
      } else if (item === "About") {
        setAboutReplay((n) => n + 1);
        setDialogVisible(true);
      } else if (item === "Settings...") {
        openSettings();
      } else if (item === "Theme: Dark") {
        setTheme("default");
      } else if (item === "Theme: Light") {
        setTheme("light");
      }
    },
    [openSettings],
  );

  return (
    <>
      <div className="litecode-dv-base relative flex h-[100dvh] w-screen flex-col overflow-clip">
        <Logo size="lg" splash />
        <TitleBar onMenuAction={handleMenuAction} sessionMode={sessionMode} remoteLabel={remoteLabel} />

        {/* clip, not hidden: hidden is still a scroll container, so focusing a
            canvas node scrolls the whole dockview. */}
        <div
          className="relative flex-1 min-h-0 overflow-clip"
          onDragOverCapture={(event) => {
            if (foreignDropIntent(event.target, event.dataTransfer, "over") === "ignore") {
              return;
            }
            event.preventDefault();
            event.dataTransfer.dropEffect = "copy";
          }}
          onDropCapture={(event) => {
            const intent = foreignDropIntent(event.target, event.dataTransfer, "drop");
            if (intent === "ignore") return;
            event.preventDefault();
            event.stopPropagation();
            if (intent === "preview") void previewForeignDrop(event.dataTransfer);
          }}
        >
          <div className="flex h-full min-h-0 w-full">
            <ShellRail />
            <div className="relative flex-1 min-w-0 h-full">
              <WorkspaceStage theme={dockviewTheme} />
            </div>
          </div>
        </div>

        <StatusBar sessionMode={sessionMode} />

        <FloatingDialog
          visible={dialogVisible}
          title="About"
          defaultWidth={440}
          defaultHeight={460}
          onClose={() => setDialogVisible(false)}
        >
          <AboutContent replay={aboutReplay} />
        </FloatingDialog>
        {settingsOpen ? <Suspense fallback={null}><LazySettingsDialog /></Suspense> : null}
      </div>
    </>
  );
}
