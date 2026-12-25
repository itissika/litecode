import { useEffect, useMemo } from "react";
import { useTranslation } from "react-i18next";
import { CaretDown, Sparkle } from "@phosphor-icons/react";

import type { AcpConfigOption } from "../api/acp";
import { useAcpStore, selectAvailableAcpClis } from "../stores/acpStore";
import { useSessionStore } from "../stores/sessionStore";
import { AcpCliLogo, acpPresetDisplayName } from "./AcpCliLogos";
import {
  Dropdown,
  dropdownItemActiveClass,
  dropdownItemClass,
} from "./ui/Dropdown";

const CHIP_CLASS =
  "h-7 text-[11px] transition-transform duration-100 hover:brightness-110 active:scale-90 active:brightness-90 disabled:pointer-events-none disabled:opacity-40 box-border inline-flex items-center gap-1.5 rounded-md border border-transparent px-2 leading-none text-(--_dk-text-muted) hover:bg-(--_dk-ix-bg-hover) hover:text-(--_dk-ix-fg-hover)";

export function EngineSwitcher({
  sessionId,
  disabled,
}: {
  sessionId: string;
  disabled: boolean;
}) {
  const { t } = useTranslation();
  const acpStatus = useAcpStore((s) => s.status);
  const loadAcp = useAcpStore((s) => s.load);
  const slice = useSessionStore((s) => s.byId.get(sessionId));
  const setSessionEngine = useSessionStore((s) => s.setSessionEngine);

  useEffect(() => {
    void loadAcp();
  }, [loadAcp]);

  const availableClis = useMemo(
    () => selectAvailableAcpClis(acpStatus),
    [acpStatus],
  );
  const activePreset = slice?.acpPreset ?? null;

  if (!activePreset && availableClis.length === 0) {
    return null;
  }

  return (
    <Dropdown
      direction="up" align="left"
      trigger={({ open, toggle }) => (
        <button
          type="button"
          disabled={disabled}
          onClick={toggle}
          data-testid="engine-switcher"
          className={`${CHIP_CLASS} ${open ? "bg-(--_dk-ix-bg-hover)" : ""}`}
          title={t("session.switchEngine")}
        >
          {activePreset ? (
            <AcpCliLogo preset={activePreset} size={13} />
          ) : (
            <Sparkle size={13} className="shrink-0" />
          )}
          <span className="max-w-24 truncate">
            {acpPresetDisplayName(activePreset)}
          </span>
          <CaretDown size={10} className="shrink-0 opacity-70" />
        </button>
      )}
    >
      {({ close }) => (
        <div className="min-w-44 p-1">
          <button
            type="button"
            className={`${dropdownItemClass} ${
              activePreset === null ? dropdownItemActiveClass : ""
            }`}
            onClick={() => {
              close();
              if (activePreset !== null) {
                setSessionEngine(sessionId, null);
              }
            }}
          >
            <Sparkle size={13} className="shrink-0" />
            <span className="truncate">LiteCode (Native)</span>
          </button>
          {availableClis.map((cli) => {
            const selected = activePreset === cli.id;
            return (
              <button
                key={cli.id}
                type="button"
                className={`${dropdownItemClass} ${
                  selected ? dropdownItemActiveClass : ""
                }`}
                onClick={() => {
                  close();
                  if (!selected) {
                    setSessionEngine(sessionId, cli.id);
                  }
                }}
              >
                <AcpCliLogo preset={cli.id} size={13} />
                <span className="truncate">{cli.display_name}</span>
              </button>
            );
          })}
        </div>
      )}
    </Dropdown>
  );
}

export function AcpOptionControls({
  sessionId,
  options,
  disabled,
}: {
  sessionId: string;
  options: AcpConfigOption[];
  disabled: boolean;
}) {
  const setAcpOption = useSessionStore((s) => s.setAcpOption);
  const pickable = options.filter((o) => o.options.length > 0);
  if (pickable.length === 0) return null;

  return (
    <div className="flex min-w-0 items-center gap-1">
      {pickable.map((opt) => {
        const currentLabel =
          opt.options.find((v) => v.value === opt.current_value)?.label ??
          (opt.current_value || opt.name);
        return (
          <Dropdown
            key={opt.id}
            direction="up" align="left"
            trigger={({ open, toggle }) => (
              <button
                type="button"
                disabled={disabled}
                onClick={toggle}
                data-testid={`acp-opt-${opt.id}`}
                className={`${CHIP_CLASS} ${open ? "bg-(--_dk-ix-bg-hover)" : ""}`}
                title={opt.name}
              >
                <span className="max-w-28 truncate">{currentLabel}</span>
                <CaretDown size={10} className="shrink-0 opacity-70" />
              </button>
            )}
          >
            {({ close }) => (
              <div className="max-h-60 min-w-44 overflow-y-auto p-1">
                {opt.options.map((choice) => {
                  const selected = choice.value === opt.current_value;
                  return (
                    <button
                      key={choice.value}
                      type="button"
                      className={`${dropdownItemClass} ${
                        selected ? dropdownItemActiveClass : ""
                      }`}
                      onClick={() => {
                        close();
                        if (!selected) {
                          setAcpOption(sessionId, opt.id, choice.value);
                        }
                      }}
                    >
                      <span className="truncate">{choice.label}</span>
                    </button>
                  );
                })}
              </div>
            )}
          </Dropdown>
        );
      })}
    </div>
  );
}
