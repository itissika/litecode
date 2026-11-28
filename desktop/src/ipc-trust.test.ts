import assert from "node:assert/strict";
import { describe, it } from "node:test";

import {
  allowedSurfaceForChannel,
  assertIpcSurface,
  classifyIpcSender,
  exactHttpOrigin,
  isAllowedNavigation,
  OPEN_WORKSPACE_CHANNEL,
  resolveWindowOpen,
  workbenchPopoutDockId,
  type IpcTrustContext,
} from "./ipc-trust";
import {
  LIST_LOCAL_WORKSPACES_CHANNEL,
  LIST_REMOTE_HISTORY_CHANNEL,
  PICK_WORKSPACE_FOLDER_CHANNEL,
  RECONNECT_REMOTE_CHANNEL,
} from "./bridge-contract";

const hubUrl = "file:///C:/Users/test/AppData/Roaming/Litecode/hub-index.html";

function context(
  activeSurface: IpcTrustContext["activeSurface"] = "hub",
): IpcTrustContext {
  return {
    activeSurface,
    hubFileUrl: hubUrl,
    workbenchOrigin: "https://workbench.example",
  };
}

function sender(url: string) {
  const mainFrame = { url };
  return { mainFrame };
}

describe("Electron IPC trust classification", () => {
  it("accepts only the exact hub file URL", () => {
    const trusted = sender(hubUrl);
    const event = { sender: trusted, senderFrame: trusted.mainFrame };
    assert.deepEqual(classifyIpcSender(event, trusted, context()), {
      trusted: true,
      surface: "hub",
    });

    for (const url of [
      `${hubUrl}?spoof=1`,
      `${hubUrl}#fragment`,
      "file:///C:/Users/test/AppData/Roaming/Litecode/other.html",
    ]) {
      const candidate = sender(url);
      assert.equal(
        classifyIpcSender(
          { sender: candidate, senderFrame: candidate.mainFrame },
          candidate,
          context(),
        ).trusted,
        false,
      );
    }
  });

  it("accepts workbench paths only at the registered exact origin", () => {
    const trusted = sender("https://workbench.example/project?q=1");
    assert.deepEqual(
      classifyIpcSender(
        { sender: trusted, senderFrame: trusted.mainFrame },
        trusted,
        context("workbench"),
      ),
      { trusted: true, surface: "workbench" },
    );

    for (const url of [
      "http://workbench.example/project",
      "https://workbench.example.evil.test/project",
      "https://user@workbench.example/project",
    ]) {
      const candidate = sender(url);
      assert.equal(
        classifyIpcSender(
          { sender: candidate, senderFrame: candidate.mainFrame },
          candidate,
          context("workbench"),
        ).trusted,
        false,
      );
    }
  });

  it("rejects foreign senders, subframes, inactive surfaces, and wrong capabilities", () => {
    const trusted = sender(hubUrl);
    const foreign = sender(hubUrl);
    assert.equal(
      classifyIpcSender(
        { sender: foreign, senderFrame: foreign.mainFrame },
        trusted,
        context(),
      ).trusted,
      false,
    );
    assert.equal(
      classifyIpcSender(
        { sender: trusted, senderFrame: { url: hubUrl } },
        trusted,
        context(),
      ).trusted,
      false,
    );
    assert.throws(
      () =>
        assertIpcSurface(
          { sender: trusted, senderFrame: trusted.mainFrame },
          trusted,
          context(),
          "workbench",
        ),
      /workbench surface required/,
    );
    assert.equal(
      classifyIpcSender(
        { sender: trusted, senderFrame: trusted.mainFrame },
        trusted,
        context("workbench"),
      ).trusted,
      false,
    );
  });
});

describe("folder picker channel surfaces", () => {
  const channel = PICK_WORKSPACE_FOLDER_CHANNEL;

  it("keeps workbench-only by default and lifts the folder picker", () => {
    assert.equal(allowedSurfaceForChannel(channel), "both");
    assert.equal(allowedSurfaceForChannel("litecode:save-layout"), "workbench");
  });

  it("accepts hub and workbench senders, still rejects fine frames", () => {
    const hubSender = sender(hubUrl);
    assert.equal(
      assertIpcSurface(
        { sender: hubSender, senderFrame: hubSender.mainFrame },
        hubSender,
        context("hub"),
        allowedSurfaceForChannel(channel),
      ),
      "hub",
    );

    const workbenchSender = sender("https://workbench.example/project");
    assert.equal(
      assertIpcSurface(
        { sender: workbenchSender, senderFrame: workbenchSender.mainFrame },
        workbenchSender,
        context("workbench"),
        allowedSurfaceForChannel(channel),
      ),
      "workbench",
    );

    assert.throws(
      () =>
        assertIpcSurface(
          { sender: hubSender, senderFrame: { url: hubUrl } },
          hubSender,
          context(),
          allowedSurfaceForChannel(channel),
        ),
      /subframe/,
    );
  });

  it("denies the folder picker from the popout document", () => {
    const popoutSender = sender(
      "https://workbench.example/popout.html?dock=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
    );
    assert.throws(
      () =>
        assertIpcSurface(
          { sender: popoutSender, senderFrame: popoutSender.mainFrame },
          popoutSender,
          context("workbench"),
          allowedSurfaceForChannel(channel),
        ),
      /popout/,
    );
  });
});

describe("open workspace channel surfaces", () => {
  it("lifts menu-bar open-workspace for the aggregated workbench", () => {
    assert.equal(OPEN_WORKSPACE_CHANNEL, "litecode:open-workspace");
    assert.equal(allowedSurfaceForChannel(OPEN_WORKSPACE_CHANNEL), "both");
  });

  it("mounts from the workbench and still rejects a popout sender", () => {
    const workbench = sender("https://workbench.example/project");
    assert.equal(
      assertIpcSurface(
        { sender: workbench, senderFrame: workbench.mainFrame },
        workbench,
        context("workbench"),
        allowedSurfaceForChannel(OPEN_WORKSPACE_CHANNEL),
      ),
      "workbench",
    );

    const popout = sender(
      "https://workbench.example/popout.html?dock=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
    );
    assert.throws(
      () =>
        assertIpcSurface(
          { sender: popout, senderFrame: popout.mainFrame },
          popout,
          context("workbench"),
          allowedSurfaceForChannel(OPEN_WORKSPACE_CHANNEL),
        ),
      /popout/,
    );
  });
});

describe("remote rail channel surfaces", () => {
  const channels = [
    LIST_REMOTE_HISTORY_CHANNEL,
    RECONNECT_REMOTE_CHANNEL,
    LIST_LOCAL_WORKSPACES_CHANNEL,
  ];

  it("lifts the rail channels for hub and workbench", () => {
    for (const channel of channels) {
      assert.equal(allowedSurfaceForChannel(channel), "both");
    }
    assert.equal(allowedSurfaceForChannel("litecode:connect-remote"), "workbench");
  });

  it("keeps unlisted channels workbench-only", () => {
    const workbench = sender("https://workbench.example/project");
    assert.equal(allowedSurfaceForChannel("litecode:list-recents"), "workbench");
    assert.throws(
      () =>
        assertIpcSurface(
          { sender: workbench, senderFrame: workbench.mainFrame },
          workbench,
          context("workbench"),
          "hub",
        ),
      /hub surface required/,
    );
  });

  it("accepts either surface and still denies popouts", () => {
    const hubSender = sender(hubUrl);
    assert.equal(
      assertIpcSurface(
        { sender: hubSender, senderFrame: hubSender.mainFrame },
        hubSender,
        context("hub"),
        allowedSurfaceForChannel(LIST_REMOTE_HISTORY_CHANNEL),
      ),
      "hub",
    );

    const workbenchSender = sender("https://workbench.example/project");
    assert.equal(
      assertIpcSurface(
        { sender: workbenchSender, senderFrame: workbenchSender.mainFrame },
        workbenchSender,
        context("workbench"),
        allowedSurfaceForChannel(RECONNECT_REMOTE_CHANNEL),
      ),
      "workbench",
    );

    const popout = sender(
      "https://workbench.example/popout.html?dock=aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee",
    );
    assert.throws(
      () =>
        assertIpcSurface(
          { sender: popout, senderFrame: popout.mainFrame },
          popout,
          context("workbench"),
          allowedSurfaceForChannel(LIST_LOCAL_WORKSPACES_CHANNEL),
        ),
      /popout/,
    );
  });
});

describe("navigation and origin policy", () => {
  it("normalizes only credential-free HTTP(S) origins", () => {
    assert.equal(exactHttpOrigin("https://example.com/a"), "https://example.com");
    assert.equal(exactHttpOrigin("http://127.0.0.1:7483/"), "http://127.0.0.1:7483");
    assert.equal(exactHttpOrigin("file:///tmp/a"), null);
    assert.equal(exactHttpOrigin("https://user@example.com/"), null);
  });

  it("keeps hub navigation exact and workbench navigation on its registered origin", () => {
    assert.equal(isAllowedNavigation("hub", hubUrl, context()), true);
    assert.equal(isAllowedNavigation("hub", `${hubUrl}#x`, context()), false);
    assert.equal(
      isAllowedNavigation(
        "workbench",
        "https://workbench.example/another/path",
        context("workbench"),
      ),
      true,
    );
    assert.equal(
      isAllowedNavigation(
        "workbench",
        "https://attacker.example/",
        context("workbench"),
      ),
      false,
    );
  });
});

const DOCK = "aaaaaaaa-bbbb-4ccc-8ddd-eeeeeeeeeeee";

describe("popout window policy", () => {
  const popout = `https://workbench.example/popout.html?dock=${DOCK}`;

  it("allows only a workbench popout page with one dock id", () => {
    assert.equal(resolveWindowOpen(popout, context("workbench")), "popout");
    assert.equal(workbenchPopoutDockId(popout, context("workbench")), DOCK);
    assert.equal(
      resolveWindowOpen("https://workbench.example/popout.html", context("workbench")),
      "deny",
    );
    assert.equal(
      resolveWindowOpen(`${popout}&next=1`, context("workbench")),
      "deny",
    );
    assert.equal(resolveWindowOpen(popout, context("hub")), "external");
    assert.equal(
      resolveWindowOpen("https://example.com/docs", context("workbench")),
      "external",
    );
    assert.equal(
      resolveWindowOpen("file:///etc/passwd", context("workbench")),
      "deny",
    );
  });

  it("rejects IPC from the popout document", () => {
    const trusted = sender(popout);
    const result = classifyIpcSender(
      { sender: trusted, senderFrame: trusted.mainFrame },
      trusted,
      context("workbench"),
    );
    assert.equal(result.trusted, false);
    if (!result.trusted) {
      assert.match(result.reason, /popout/);
    }
  });
});
