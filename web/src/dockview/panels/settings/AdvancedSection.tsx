import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";

import { useSettingsStore } from "../../../stores/settingsStore";
import { Select } from "../../../components/ui/Select";
import {
  FieldLabel,
  SectionHeader,
  SettingsPageShell,
  useSettingsSaveBlocked,
} from "./shared";
import {
  shouldHydrateDraftFromStore,
  useDocPersist,
  useSettingsPersist,
} from "./persist";

const LOG_LEVELS = ["trace", "debug", "info", "warn", "error"] as const;

function snapshotLogLevel(): string {
  return useSettingsStore.getState().log?.level ?? "info";
}

export function AdvancedSection() {
  const { t } = useTranslation();
  const log = useSettingsStore((s) => s.log);
  const saveBlocked = useSettingsSaveBlocked();
  const logPersist = useDocPersist("log");
  const saveLog = useSettingsStore((s) => s.saveLog);
  const [logLevel, setLogLevel] = useState(snapshotLogLevel);

  useEffect(() => {
    if (shouldHydrateDraftFromStore(logPersist.persistStatus)) {
      setLogLevel(log?.level ?? "info");
    }
  }, [log, logPersist.persistStatus]);

  useSettingsPersist(logLevel, {
    debounceMs: 400,
    setStatus: logPersist.setPersistStatus,
    serialize: (value) => ({ ok: value || null }),
    commit: (level) => saveLog(level),
    revert: () => setLogLevel(snapshotLogLevel()),
  });

  return (
    <SettingsPageShell title={t("settings.advanced.title")}>
      <div className="space-y-6">
        <div className="settings-card space-y-3 p-4">
          <SectionHeader title={t("settings.advanced.logLevel")} />
          <FieldLabel>{t("settings.advanced.level")}</FieldLabel>
          <Select
            value={logLevel}
            onChange={setLogLevel}
            options={LOG_LEVELS.map((level) => ({
              value: level,
              label: level,
            }))}
            disabled={saveBlocked}
            className="w-full"
          />
        </div>
      </div>
    </SettingsPageShell>
  );
}
