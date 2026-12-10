import type { McpServerDefinition } from "../../../api/settings";
import type { SerializeResult } from "./persist";

const TOOL_ID_RE = /^[a-z][a-z0-9_]*$/;

export function parseMcpJson(
  text: string,
  expectedId?: string | null,
): SerializeResult<{ id: string; def: McpServerDefinition }> {
  try {
    const raw = JSON.parse(text) as Record<string, unknown>;
    if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
      return { skip: "invalid" };
    }
    const id = typeof raw.id === "string" ? raw.id.trim() : "";
    if (!TOOL_ID_RE.test(id)) return { skip: "invalid" };
    if (expectedId && id !== expectedId) return { skip: "invalid" };
    const command = typeof raw.command === "string" ? raw.command.trim() : "";
    const transportRaw = raw.transport;
    let transport: McpServerDefinition["transport"] = { type: "stdio" };
    if (
      transportRaw &&
      typeof transportRaw === "object" &&
      !Array.isArray(transportRaw)
    ) {
      const t = transportRaw as Record<string, unknown>;
      if (t.type === "remote") {
        if (typeof t.url !== "string" || !t.url.trim())
          return { skip: "invalid" };
        const headers =
          t.headers &&
          typeof t.headers === "object" &&
          !Array.isArray(t.headers)
            ? Object.fromEntries(
                Object.entries(t.headers as Record<string, unknown>).filter(
                  (entry): entry is [string, string] =>
                    typeof entry[1] === "string",
                ),
              )
            : {};
        transport = { type: "remote", url: t.url.trim(), headers };
      } else if (t.type === "stdio" || t.type == null) {
        transport = { type: "stdio" };
      } else {
        return { skip: "invalid" };
      }
    }
    if (transport?.type !== "remote" && !command) return { skip: "invalid" };
    const args = Array.isArray(raw.args)
      ? raw.args.filter((x): x is string => typeof x === "string")
      : [];
    const env =
      raw.env && typeof raw.env === "object" && !Array.isArray(raw.env)
        ? Object.fromEntries(
            Object.entries(raw.env as Record<string, unknown>).filter(
              (entry): entry is [string, string] =>
                typeof entry[1] === "string",
            ),
          )
        : {};
    const timeout =
      typeof raw.timeout === "number" && raw.timeout > 0 ? raw.timeout : 60;
    return {
      ok: {
        id,
        def: {
          command,
          args,
          env,
          transport: transport ?? { type: "stdio" },
          timeout,
        },
      },
    };
  } catch {
    return { skip: "invalid" };
  }
}
