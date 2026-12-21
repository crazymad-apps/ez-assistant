import { describe, expect, it, vi } from "vitest";
import type { RuntimeCommand, UiAppDomSnapshot } from "@ez-assistant/protocol";
import { AppController } from "../../src/features/resource-workspace/AppController";
import { ResourceWorkspaceStore } from "../../src/features/resource-workspace/ResourceWorkspaceStore";
import type { RuntimeClient } from "../../src/runtime-client/RuntimeClient";

function sampleSnapshot(): UiAppDomSnapshot {
  return {
    captured_at_ms: 1_700_000_000_000,
    loading: false,
    active_tabs: ["灵感瀑布流"],
    headings: ["Hibrush 灵感瀑布流"],
    forms: [{ label: "搜索", field_type: "text", value: "盲盒" }],
    visible_items: [
      {
        title: "1. 黑白事业愿景板",
        image_alt: "黑白事业愿景板",
        image_src: "https://hibrush.logicstorm.cn/1.jpg",
        in_viewport: true,
      },
    ],
    summary_text: "Hibrush 灵感瀑布流 | 1. 黑白事业愿景板",
    truncated: false,
  };
}

describe("Workbench app context & inspection", () => {
  it("toggles readable state, guards stale generation during refresh, and reports model_context only when readable", async () => {
    const commands: RuntimeCommand[] = [];
    const client = {
      address: "http://127.0.0.1:7322",
      command: vi.fn(async (command: RuntimeCommand) => {
        commands.push(command);
        return { type: command.type, payload: undefined };
      }),
    } as unknown as RuntimeClient;

    const onChange = vi.fn();
    const controller = new AppController(
      { type: "plugin", name: "hibrush", entry_id: "hibrush-studio" },
      undefined,
      {},
      () => client,
      "app:app-1",
      onChange,
    );

    // Simulate connected session-scoped workbench
    await controller.load(false, { type: "session", session_id: "s_1" }).catch(() => undefined);
    controller.setConnectionState("connected");

    // 1. Report model_context when readable=true
    controller.reportModelContext({
      structured_content: { tab: "灵感瀑布流" },
    });
    expect(commands.some((cmd) => cmd.type === "update_ui_app_model_context")).toBe(true);

    // 2. Inspect DOM + optional screenshot succeeds while generation is unchanged
    controller.setInspector(async () => sampleSnapshot());
    controller.setScreenshotCapturer(async () => ({
      media_type: "image/jpeg",
      base64: "ZmFrZS1qcGVn",
    }));
    const ok = await controller.inspectDom({ ready_wait_ms: 50, include_screenshot: true });
    expect(ok.status).toBe("ok");
    expect(ok.snapshot?.visible_items[0]?.title).toBe("1. 黑白事业愿景板");
    expect(ok.screenshot_media_type).toBe("image/jpeg");
    expect(ok.screenshot_base64).toBe("ZmFrZS1qcGVn");

    // 3. If page refreshes mid-inspect (generation increments), outcome degrades to reloading
    let resolveDelayed!: (snap: UiAppDomSnapshot) => void;
    controller.setInspector(
      () =>
        new Promise<UiAppDomSnapshot>((resolve) => {
          resolveDelayed = resolve;
        }),
    );
    const pendingInspect = controller.inspectDom(50);
    controller.disconnect();
    resolveDelayed(sampleSnapshot());
    const midRefresh = await pendingInspect;
    expect(midRefresh.status).toBe("reloading");

    // 4. Pausing readable blocks both model_context and DOM inspect
    controller.setConnectionState("connected");
    controller.setInspector(async () => sampleSnapshot());
    controller.toggleReadable();
    expect(controller.readable).toBe(false);
    const before = commands.length;
    controller.reportModelContext({ structured_content: { should_skip: true } });
    expect(commands.length).toBe(before);
    const blocked = await controller.inspectDom(50);
    expect(blocked.status).toBe("unreadable");
  });

  it("syncs open app directory to Runtime and clears on tab close", async () => {
    const commands: RuntimeCommand[] = [];
    const client = {
      address: "http://127.0.0.1:7322",
      command: vi.fn(async (command: RuntimeCommand) => {
        commands.push(command);
        return { type: command.type, payload: undefined };
      }),
    } as unknown as RuntimeClient;

    const store = new ResourceWorkspaceStore(() => client);
    const group = store.ensureGroup("session:s_1");
    store.selectScope("session:s_1");

    // No sync sent when no app tabs exist
    await store.flushSessionUiAppsSync("s_1");
    expect(commands).toHaveLength(0);

    // Opening an app tab syncs the session directory
    const controller = store.openApp(
      { type: "plugin", name: "hibrush", entry_id: "hibrush-studio" },
      {},
      undefined,
      group,
    );
    await store.flushSessionUiAppsSync("s_1");
    expect(commands).toHaveLength(1);
    expect(commands[0]).toMatchObject({
      type: "sync_session_ui_apps",
      payload: {
        session_id: "s_1",
        apps: [
          expect.objectContaining({
            tab_id: controller.tab_id,
            plugin_name: "hibrush",
            entry_id: "hibrush-studio",
            active: true,
            readable: true,
          }),
        ],
      },
    });
    expect(store.findAppController("s_1", controller.tab_id)).toBe(controller);

    // Toggling readable re-syncs with readable=false
    controller.toggleReadable();
    await store.flushSessionUiAppsSync("s_1");
    expect(commands.at(-1)).toMatchObject({
      type: "sync_session_ui_apps",
      payload: {
        session_id: "s_1",
        apps: [expect.objectContaining({ readable: false })],
      },
    });

    // Closing the app tab clears Runtime directory with apps: []
    store.closeTab(controller.tab_id, group);
    await store.flushSessionUiAppsSync("s_1");
    expect(commands.at(-1)).toMatchObject({
      type: "sync_session_ui_apps",
      payload: { session_id: "s_1", apps: [] },
    });
    store.dispose();
  });

  it("waits briefly when inspecting a reloading workbench and degrades cleanly if still connecting", async () => {
    const client = {
      address: "http://127.0.0.1:7322",
      command: vi.fn(async (command: RuntimeCommand) => ({ type: command.type, payload: undefined })),
    } as unknown as RuntimeClient;

    const controller = new AppController(
      { type: "plugin", name: "hibrush", entry_id: "hibrush-studio" },
      undefined,
      {},
      () => client,
      "app:app-2",
    );
    controller.setConnectionState("connecting");
    controller.setInspector(async () => sampleSnapshot());

    // Simulate handshake completing within ready window
    setTimeout(() => controller.setConnectionState("connected"), 15);
    const resolved = await controller.inspectDom(200);
    expect(resolved.status).toBe("ok");
    expect(resolved.snapshot?.active_tabs).toEqual(["灵感瀑布流"]);

    // If still connecting past ready window, degrades to reloading without throwing
    controller.setConnectionState("connecting");
    const reloading = await controller.inspectDom(20);
    expect(reloading.status).toBe("reloading");
  });
});
