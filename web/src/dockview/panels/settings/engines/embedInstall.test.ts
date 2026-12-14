import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ComponentProgressEvent } from "../../../../api/auth";
import * as workspace from "../../../../api/workspace";
import {
  ENGINES_CHANGED_EVENT,
  installEmbedInstallWatcher,
  restartRetrievalAfterEmbedInstall,
} from "./embedInstall";
import { stubDesktopBridge } from "../../../../test/desktopBridge";

const reconcileDaemonEngines = vi.spyOn(workspace, "reconcileDaemonEngines");

let changed = 0;
const onChanged = () => {
  changed += 1;
};

beforeEach(() => {
  changed = 0;
  reconcileDaemonEngines.mockReset().mockResolvedValue({
    embedding_model: {
      model_dir: "C:\\models",
      model_path: "C:\\models\\model.onnx",
      tokenizer_path: "C:\\models\\tokenizer.json",
      model_found: true,
      tokenizer_found: true,
      ready: true,
    },
    embed_worker: { alive: false, pid: null },
    daemon_running: true,
    retrieval_enabled: true,
    lsp_default_enabled: true,
    retrieval_accepted: true,
  });
  window.addEventListener(ENGINES_CHANGED_EVENT, onChanged);
});

afterEach(() => {
  window.removeEventListener(ENGINES_CHANGED_EVENT, onChanged);
  delete window.litecode;
});

describe("restartRetrievalAfterEmbedInstall", () => {
  it("triggers one global daemon reconcile and broadcasts engines-changed", async () => {
    await restartRetrievalAfterEmbedInstall();
    expect(reconcileDaemonEngines).toHaveBeenCalledTimes(1);
    expect(changed).toBe(1);
  });

  it("dedupes overlapping calls and still notifies on transient server errors", async () => {
    reconcileDaemonEngines.mockRejectedValueOnce(new Error("daemon busy"));
    const warn = vi.spyOn(console, "warn").mockImplementation(() => undefined);
    await Promise.all([
      restartRetrievalAfterEmbedInstall(),
      restartRetrievalAfterEmbedInstall(),
    ]);
    expect(reconcileDaemonEngines).toHaveBeenCalledTimes(1);
    expect(changed).toBe(1);
    warn.mockRestore();
  });
});

describe("installEmbedInstallWatcher", () => {
  function bridge(mode: "local" | "remote") {
    let handler: ((event: ComponentProgressEvent) => void) | null = null;
    window.litecode = stubDesktopBridge({
      getSessionMode: () => mode,
      onComponentProgress: (h) => {
        handler = h;
        return () => {
          handler = null;
        };
      },
    });
    return {
      emit: (event: ComponentProgressEvent) => handler?.(event),
      attached: () => handler !== null,
    };
  }

  it("reconciles on embed-model done and ignores other components or phases", async () => {
    const b = bridge("local");
    const stop = installEmbedInstallWatcher();
    expect(b.attached()).toBe(true);

    b.emit({ id: "linux-server", phase: "done", message: "", percent: 100 });
    b.emit({ id: "embed-model", phase: "downloading", message: "", percent: 40 });
    expect(reconcileDaemonEngines).not.toHaveBeenCalled();

    b.emit({ id: "embed-model", phase: "done", message: "", percent: 100 });
    await vi.waitFor(() => expect(reconcileDaemonEngines).toHaveBeenCalledTimes(1));
    stop();
    expect(b.attached()).toBe(false);
  });

  it("skips wiring in remote session mode", () => {
    const b = bridge("remote");
    installEmbedInstallWatcher();
    expect(b.attached()).toBe(false);
  });
});
