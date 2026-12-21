import { describe, expect, it, vi } from "vitest";
import type { RuntimeCommand, UiAppDomSnapshot } from "@ez-assistant/protocol";
import { AppController } from "../../src/features/resource-workspace/AppController";
import { ResourceWorkspaceStore } from "../../src/features/resource-workspace/ResourceWorkspaceStore";
import type { RuntimeClient } from "../../src/runtime-client/RuntimeClient";

function sampleSnapshot(snapshot_seq = 1): UiAppDomSnapshot {
  return {
    captured_at_ms: 1_700_000_000_000,
    snapshot_seq,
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
    interactive_elements: [
      {
        ref: "e1",
        kind: "input:text",
        label: "搜索",
        value: "盲盒",
        in_viewport: true,
      },
      {
        ref: "e2",
        kind: "button",
        label: "搜索",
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

  it("supports 3-state access_mode cycling, DOM & semantic actuation, stale generation guards, and focusAppTab", async () => {
    const commands: RuntimeCommand[] = [];
    const client = {
      address: "http://127.0.0.1:7322",
      command: vi.fn(async (command: RuntimeCommand) => {
        commands.push(command);
        return { type: command.type, payload: undefined };
      }),
    } as unknown as RuntimeClient;

    const store = new ResourceWorkspaceStore(() => client);
    const group = store.ensureGroup("session:s_act");
    store.selectScope("session:s_act");
    const controller = store.openApp(
      { type: "plugin", name: "hibrush", entry_id: "hibrush-studio" },
      {},
      undefined,
      group,
    );
    await store.flushSessionUiAppsSync("s_act");

    // Default access_mode is interactive
    expect(controller.access_mode).toBe("interactive");
    expect(controller.readable).toBe(true);
    expect(commands.at(-1)).toMatchObject({
      type: "sync_session_ui_apps",
      payload: {
        session_id: "s_act",
        apps: [expect.objectContaining({ access_mode: "interactive", readable: true })],
      },
    });

    // Simulate connected session-scoped page with DOM actuator + semantic action handler
    await controller.load(false, { type: "session", session_id: "s_act" }).catch(() => undefined);
    controller.setConnectionState("connected");
    const actDom = vi.fn(async () => ({
      status: "ok" as const,
      step_results: [{ index: 0, op: "click", ref: "e2", ok: true, summary: "clicked 搜索" }],
      snapshot: sampleSnapshot(2),
    }));
    const invokeAction = vi.fn(async (name: string, args: Record<string, unknown>) => ({
      ok: true,
      result: { action: name, args },
    }));
    controller.setInspector(async () => sampleSnapshot(3));
    controller.setActuator({ actDom, invokeAction });

    // Report declared actions to Runtime
    controller.reportDeclaredActions([
      { name: "fill_prompt", description: "预填提示词", destructive: false },
    ]);
    expect(commands.some((cmd) => cmd.type === "register_ui_app_actions")).toBe(true);

    // 1. DOM batch act succeeds when generation matches
    const domRes = await controller.act(
      { kind: "dom", snapshot_seq: 1, steps: [{ op: "click", ref: "e2" }] },
      controller.generation,
    );
    expect(domRes.status).toBe("ok");
    expect(domRes.snapshot?.snapshot_seq).toBe(2);
    expect(actDom).toHaveBeenCalledTimes(1);

    // 2. Semantic app_action succeeds and returns post-action snapshot
    const semanticRes = await controller.act(
      { kind: "app_action", name: "fill_prompt", arguments: { prompt: "咖啡馆" } },
      controller.generation,
    );
    expect(semanticRes.status).toBe("ok");
    expect(semanticRes.action_result).toEqual({ action: "fill_prompt", args: { prompt: "咖啡馆" } });
    expect(semanticRes.snapshot?.snapshot_seq).toBe(3);

    // 3. Stale generation guard returns stale_ref + fresh snapshot without invoking actuator
    const staleRes = await controller.act(
      { kind: "dom", snapshot_seq: 1, steps: [{ op: "click", ref: "e2" }] },
      controller.generation + 99,
    );
    expect(staleRes.status).toBe("stale_ref");
    expect(staleRes.snapshot?.snapshot_seq).toBe(3);
    expect(actDom).toHaveBeenCalledTimes(1);

    // 4. Cycling to read_only blocks act() while keeping inspectDom() working
    controller.cycleAccessMode();
    expect(controller.access_mode).toBe("read_only");
    expect(controller.readable).toBe(true);
    const roAct = await controller.act(
      { kind: "dom", snapshot_seq: 3, steps: [{ op: "click", ref: "e2" }] },
      controller.generation,
    );
    expect(roAct.status).toBe("read_only");
    const roInspect = await controller.inspectDom(50);
    expect(roInspect.status).toBe("ok");

    // 5. Cycling to off blocks both inspectDom() and act(), then cycles back to interactive
    controller.cycleAccessMode();
    expect(controller.access_mode).toBe("off");
    expect(controller.readable).toBe(false);
    expect((await controller.act({ kind: "dom", steps: [{ op: "click", ref: "e2" }] }, controller.generation)).status).toBe("unreadable");
    controller.cycleAccessMode();
    expect(controller.access_mode).toBe("interactive");

    // 6. focusAppTab switches a background app tab back to active
    store.activateTab("context");
    expect(group.active_tab_key).toBe("context");
    expect(store.focusAppTab("s_act", controller.tab_id)).toBe(true);
    expect(group.active_tab_key).toBe(controller.tab_id);

    store.dispose();
  });

  it("isolates hanging screenshot capture so DOM snapshot still succeeds cleanly", async () => {
    vi.useFakeTimers();
    try {
      const client = {
        address: "http://127.0.0.1:7322",
        command: vi.fn(async (command: RuntimeCommand) => ({ type: command.type, payload: undefined })),
      } as unknown as RuntimeClient;

      const controller = new AppController(
        { type: "plugin", name: "hibrush", entry_id: "hibrush-studio" },
        undefined,
        {},
        () => client,
        "app:app-timeout",
      );
      await controller.load(false, { type: "session", session_id: "s_shot" }).catch(() => undefined);
      controller.setConnectionState("connected");
      controller.setInspector(async () => sampleSnapshot(7));
      // 模拟原生截图永不返回，不应拖垮 DOM 快照
      controller.setScreenshotCapturer(() => new Promise(() => undefined));

      const promise = controller.inspectDom({ ready_wait_ms: 50, include_screenshot: true });
      await vi.advanceTimersByTimeAsync(4600);
      const outcome = await promise;
      expect(outcome.status).toBe("ok");
      expect(outcome.snapshot?.snapshot_seq).toBe(7);
      expect(outcome.screenshot_base64).toBeUndefined();
    } finally {
      vi.useRealTimers();
    }
  });

  it("collects hover-reveal card buttons with card titles, deduplicates card-body items, and allows clicking them in sandbox proxy", async () => {
    const fsMod = (await import(/* @vite-ignore */ "node:" + "fs")) as {
      readFileSync: (p: string, enc: string) => string;
    };
    const proxySource = fsMod.readFileSync("../runtime-host/src/http/ui_sandbox/proxy.js", "utf8");
    const startMarker = "const lifecycle = `<script>(() => {";
    const endMarker = "        })()<` + \"/script>\";";
    const startIdx = proxySource.indexOf(startMarker);
    const endIdx = proxySource.indexOf(endMarker);
    expect(startIdx).toBeGreaterThan(-1);
    expect(endIdx).toBeGreaterThan(startIdx);
    const rawScript =
      "(() => {" +
      proxySource
        .slice(startIdx + startMarker.length, endIdx)
        .replace("${JSON.stringify(click_nonce)}", "null")
        .replace("${JSON.stringify(inspect_nonce)}", "\"test-nonce\"")
        .replace("document.currentScript.remove();", "")
        .replace(/\\\\/g, "\\") +
      "})();";

    document.body.innerHTML = `
      <main>
        <article class="card">
          <div class="thumb-wrap">
            <img src="https://hibrush.logicstorm.cn/1.jpg" alt="1. 旅行愿望手帐" />
            <button class="thumb-fab" style="opacity:0">填入表单</button>
          </div>
          <div class="card-body"><div class="card-title">1. 旅行愿望手帐</div></div>
        </article>
        <article class="card">
          <div class="thumb-wrap">
            <img src="https://hibrush.logicstorm.cn/4.jpg" alt="4. 室内斜角俯视手持智能手机镜面自拍" />
            <button class="thumb-fab" style="opacity:0">填入表单</button>
          </div>
          <div class="card-body"><div class="card-title">4. 室内斜角俯视手持智能手机镜面自拍</div></div>
        </article>
      </main>
    `;

    // Give cards & buttons non-zero layout boxes in jsdom
    for (const el of Array.from(document.querySelectorAll("article, button, img, div"))) {
      Object.defineProperty(el, "getBoundingClientRect", {
        configurable: true,
        value: () => ({ left: 10, top: 10, right: 200, bottom: 200, width: 190, height: 190 }),
      });
    }

    const clickedTitles: string[] = [];
    for (const btn of Array.from(document.querySelectorAll("button.thumb-fab"))) {
      btn.addEventListener("click", () => {
        const title = btn.closest("article")?.querySelector(".card-title")?.textContent ?? "";
        clickedTitles.push(title);
      });
    }

    const posted: Array<Record<string, unknown>> = [];
    const origPostMessage = window.parent.postMessage.bind(window.parent);
    vi.spyOn(window.parent, "postMessage").mockImplementation((msg: unknown) => {
      posted.push(msg as Record<string, unknown>);
    });

    try {
      // Execute the injected sandbox collector script
      // eslint-disable-next-line @typescript-eslint/no-implied-eval
      new Function(rawScript)();

      // 1. Trigger inspect-page
      window.dispatchEvent(
        new MessageEvent("message", {
          source: window.parent,
          data: {
            jsonrpc: "2.0",
            method: "ez-assistant/internal/inspect-page",
            params: { nonce: "test-nonce", id: 1 },
          },
        }),
      );
      const inspectMsg = posted.find((m) => m.method === "ez-assistant/internal/inspect-page-result") as
        | { params: { snapshot: UiAppDomSnapshot } }
        | undefined;
      expect(inspectMsg).toBeDefined();
      const snap = inspectMsg!.params.snapshot;

      // card + nested card-body must be deduplicated into exactly 2 items with image_src
      expect(snap.visible_items).toHaveLength(2);
      expect(snap.visible_items.every((item) => Boolean(item.image_src))).toBe(true);

      // hover-reveal opacity:0 buttons must be collected and labeled with their parent card title
      const card4Btn = snap.interactive_elements.find((e) =>
        e.label.includes("填入表单") && e.label.includes("4. 室内斜角俯视手持智能手机镜面自拍"),
      );
      expect(card4Btn).toBeDefined();

      // 2. Click card #4's hover-reveal button via act-page
      window.dispatchEvent(
        new MessageEvent("message", {
          source: window.parent,
          data: {
            jsonrpc: "2.0",
            method: "ez-assistant/internal/act-page",
            params: {
              nonce: "test-nonce",
              id: 2,
              snapshot_seq: snap.snapshot_seq,
              steps: [{ op: "click", ref: card4Btn!.ref }],
            },
          },
        }),
      );
      await new Promise((r) => setTimeout(r, 350));
      const actMsg = posted.find((m) => m.method === "ez-assistant/internal/act-page-result") as
        | { params: { outcome: { status: string } } }
        | undefined;
      expect(actMsg?.params.outcome.status).toBe("ok");
      expect(clickedTitles).toEqual(["4. 室内斜角俯视手持智能手机镜面自拍"]);
    } finally {
      window.parent.postMessage = origPostMessage;
      vi.restoreAllMocks();
      document.body.innerHTML = "";
    }
  });
});
