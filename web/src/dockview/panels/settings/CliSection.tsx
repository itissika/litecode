import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowsClockwise, Check, Copy } from "@phosphor-icons/react";

import type { AcpCliStatusItem } from "../../../api/acp";
import { AcpCliLogo } from "../../../components/AcpCliLogos";
import { SettingsSkeleton } from "../../../components/ui/Skeleton";
import { Switch } from "../../../components/ui/Switch";
import { useAcpStore } from "../../../stores/acpStore";
import { SectionHeader, SettingsPageShell } from "./shared";

function CopyHint({ label, value }: { label: string; value: string }) {
  const [copied, setCopied] = useState(false);
  return (
    <div className="flex items-center gap-2 text-dk-xs">
      <span className="w-16 shrink-0 text-(--_dk-text-muted)">{label}</span>
      <code className="min-w-0 flex-1 truncate rounded bg-(--_dk-editor) px-1.5 py-0.5 font-mono text-[11px] text-(--_dk-text-secondary)">
        {value}
      </code>
      <button
        type="button"
        className="btn btn-icon h-6 w-6 shrink-0"
        title={label}
        onClick={() => {
          void navigator.clipboard?.writeText(value);
          setCopied(true);
          window.setTimeout(() => setCopied(false), 1200);
        }}
      >
        {copied ? <Check size={12} /> : <Copy size={12} />}
      </button>
    </div>
  );
}

function CliCard({
  cli,
  busy,
  onToggle,
  onSaveOverride,
}: {
  cli: AcpCliStatusItem;
  busy: boolean;
  onToggle: (enabled: boolean) => void;
  onSaveOverride: (cmd: string) => void;
}) {
  const { t } = useTranslation();
  const [draftPath, setDraftPath] = useState(cli.command_override ?? "");

  useEffect(() => {
    setDraftPath(cli.command_override ?? "");
  }, [cli.command_override]);

  const protocolLabel =
    cli.protocol_kind === "native_acp"
      ? t("settings.cli.protocolNative")
      : t("settings.cli.protocolBridge");
  const statusTag = !cli.installed
    ? { cls: "tag-neutral", text: t("settings.cli.notInstalled") }
    : cli.enabled
      ? {
          cls: "tag-ok",
          text: cli.version
            ? `${t("settings.cli.ready")} · ${cli.version}`
            : t("settings.cli.ready"),
        }
      : { cls: "tag-neutral", text: t("settings.cli.disabled") };

  const dirty = draftPath.trim() !== (cli.command_override ?? "").trim();

  return (
    <div
      data-testid={`acp-cli-card-${cli.id}`}
      className="settings-card space-y-3 p-4"
    >
      <div className="flex items-center justify-between gap-3">
        <div className="flex min-w-0 items-center gap-2.5">
          <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-md border border-(--_dk-line) bg-(--_dk-editor) text-(--_dk-text-primary)">
            <AcpCliLogo preset={cli.id} size={15} />
          </span>
          <div className="min-w-0">
            <div className="flex items-center gap-2">
              <span className="text-sm font-medium text-(--_dk-text-primary)">
                {cli.display_name}
              </span>
              <span className="tag tag-neutral tag-sm">{protocolLabel}</span>
              <span className={`tag ${statusTag.cls} tag-sm`}>
                {statusTag.text}
              </span>
            </div>
            <p className="truncate font-mono text-dk-xs text-(--_dk-text-muted)">
              {cli.resolved_path ?? cli.default_command}
            </p>
          </div>
        </div>
        <Switch
          checked={cli.enabled}
          disabled={busy}
          aria-label={cli.display_name}
          onChange={onToggle}
        />
      </div>

      <div className="space-y-2 border-t border-(--_dk-line) pt-3">
        <div className="flex items-center gap-2">
          <label
            htmlFor={`acp-cmd-${cli.id}`}
            className="w-16 shrink-0 text-dk-xs text-(--_dk-text-muted)"
          >
            {t("settings.cli.commandOverride")}
          </label>
          <input
            id={`acp-cmd-${cli.id}`}
            type="text"
            value={draftPath}
            placeholder={cli.default_command}
            onChange={(e) => setDraftPath(e.target.value)}
            className="min-w-0 flex-1 rounded border border-(--_dk-line) bg-(--_dk-editor) px-2 py-1 font-mono text-xs text-(--_dk-text-primary) outline-none focus:border-(--_dk-ix-ring)"
          />
          {dirty ? (
            <button
              type="button"
              disabled={busy}
              className="btn btn-sm"
              onClick={() => onSaveOverride(draftPath)}
            >
              {t("common.save")}
            </button>
          ) : null}
        </div>
        <CopyHint label={t("settings.cli.install")} value={cli.install_hint} />
        <CopyHint label={t("settings.cli.login")} value={cli.login_hint} />
      </div>
    </div>
  );
}

export function CliSection() {
  const { t } = useTranslation();
  const status = useAcpStore((s) => s.status);
  const loading = useAcpStore((s) => s.loading);
  const probing = useAcpStore((s) => s.probing);
  const saving = useAcpStore((s) => s.saving);
  const error = useAcpStore((s) => s.error);
  const load = useAcpStore((s) => s.load);
  const probe = useAcpStore((s) => s.probe);
  const updateConfig = useAcpStore((s) => s.updateConfig);

  useEffect(() => {
    void load(true);
  }, [load]);

  if (loading && !status) {
    return (
      <SettingsPageShell title={t("settings.cli.title")}>
        <SettingsSkeleton />
      </SettingsPageShell>
    );
  }

  return (
    <SettingsPageShell
      title={t("settings.cli.title")}
      actions={
        <button
          type="button"
          className="btn btn-icon"
          disabled={probing}
          aria-label={t("settings.cli.probe")}
          title={t("settings.cli.probe")}
          onClick={() => void probe()}
        >
          <ArrowsClockwise
            size={16}
            className={probing ? "animate-spin" : undefined}
          />
        </button>
      }
    >
      <div className="space-y-5">
        {error ? (
          <p className="text-sm text-(--_dk-red-500)">{error}</p>
        ) : null}

        <p className="rounded-md border border-(--_dk-line) bg-(--_dk-editor) px-3 py-2 text-dk-xs text-(--_dk-text-secondary)">
          {t("settings.cli.complianceNote")}
        </p>

        <section className="space-y-2">
          <SectionHeader title={t("settings.cli.injectToolsTitle")} divider>
            <Switch
              checked={status?.inject_litecode_tools ?? true}
              disabled={saving || !status}
              aria-label={t("settings.cli.injectToolsTitle")}
              onChange={(checked) =>
                void updateConfig({ inject_litecode_tools: checked })
              }
            />
          </SectionHeader>
          <p className="pl-4 text-dk-xs text-(--_dk-text-secondary)">
            {t("settings.cli.injectToolsDesc")}
          </p>
        </section>

        <section className="space-y-2">
          <SectionHeader title={t("settings.cli.claudeApiOnlyTitle")} divider>
            <Switch
              checked={status?.claude_api_only ?? false}
              disabled={saving || !status}
              aria-label={t("settings.cli.claudeApiOnlyTitle")}
              onChange={(checked) =>
                void updateConfig({ claude_api_only: checked })
              }
            />
          </SectionHeader>
          <p className="pl-4 text-dk-xs text-(--_dk-text-secondary)">
            {t("settings.cli.claudeApiOnlyDesc")}
          </p>
        </section>

        <section className="space-y-3">
          <SectionHeader title={t("settings.cli.officialClis")} divider />
          <div className="space-y-3">
            {(status?.clis ?? []).map((cli) => (
              <CliCard
                key={cli.id}
                cli={cli}
                busy={saving || probing}
                onToggle={(enabled) =>
                  void updateConfig({ cli_id: cli.id, enabled })
                }
                onSaveOverride={(command_override) =>
                  void updateConfig({ cli_id: cli.id, command_override })
                }
              />
            ))}
          </div>
        </section>
      </div>
    </SettingsPageShell>
  );
}
