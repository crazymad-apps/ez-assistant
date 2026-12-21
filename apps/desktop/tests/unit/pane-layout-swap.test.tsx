import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ApplicationSnapshot, SessionSummary } from "@ez-assistant/protocol";
import { AppShell } from "../../src/app/AppShell";
import { AppMessageProvider } from "../../src/components/AppMessage";
import { ApplicationConnectionContext } from "../../src/features/runtime-access/ApplicationConnectionContext";
import type { ApplicationConnectionStore } from "../../src/features/runtime-access/ApplicationConnectionStore";
import { RootStore } from "../../src/stores/RootStore";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";
import { sidebarFixture } from "../support/sidebarFixture";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
  vi.restoreAllMocks();
  delete document.documentElement.dataset.paneDragging;
  delete document.documentElement.dataset.sidebarResizing;
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1024 });
});

function sessionSummary(session_id: string, title: string, updated_at_ms: number): SessionSummary {
  return {
    session_id,
    title,
    model_selection: { source: "local", provider_instance_id: "provider-1", model_id: "fixture" },
    lifecycle: "active",
    role: "standard",
    current_variant: "build",
    approval_mode: "ask",
    workspace_id: null,
    active_run_id: null,
    message_count: 0,
    queued_input_count: 0,
    resume_required: false,
    created_at_ms: 1,
    updated_at_ms,
    archived_at_ms: null,
    is_pinned: false,
    title_origin: "user",
    pending_approval_count: 0,
    active_child_count: 0,
    active_run_status: null,
  };
}

function createStore(): RootStore {
  const store = new RootStore();
  const snapshot: ApplicationSnapshot = {
    runtime_lifecycle: "running",
    ...sidebarFixture({
      active_next: null,
      archived_next: null,
      active: [
        sessionSummary("session-1", "主对话测试", 2),
        sessionSummary("session-2", "另一条会话", 1),
      ],
      archived: [],
    }),
    configuration: {
      config_path: null,
      revision: "fixture-revision",
      state: "ready",
      schema_version: 1,
      issues: [],
    },
    providers: [],
    model_settings: { default_model: null, vision_model: null },
    workspaces: [],
    controller_availability: { status: "unavailable" },
    additional_controller_count: 0,
    capabilities: {
      conversation_paging: true,
      mcp_tools: true,
      mcp_management: true,
      session_commands: true,
      user_message_edit: false,
      tool_detail: true,
      queue_control: true,
      approval_queue: true,
      child_task_view: true,
      conversation_search: true,
    },
  };
  store.local_connection.markConnected("fixture", {
    mode: "personal",
    min_compatible_version: "0.28.0",
    runtime_version: "0.37.2",
    max_command_bytes: 65536,
    max_attachment_bytes: null,
    sse: true,
    streaming_upload: true,
    features: [],
  });
  store.projection.applyApplicationSnapshot({ observed_sequence: 1, value: snapshot });
  store.navigation.setViewportWidth(1440);
  store.navigation.selectSession("session-1");
  return store;
}

function renderShell(store: RootStore) {
  Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
  const connection = {
    desktop: false,
    account_label: "测试用户",
    host_label: "本机 Host",
    session: null,
    updates: { visible: false },
    showPassword: vi.fn(),
    openWeb: vi.fn(),
    requestLogout: vi.fn(),
  } as unknown as ApplicationConnectionStore;
  return render(
    <AppMessageProvider>
      <ApplicationConnectionContext.Provider value={connection}>
        <RootStoreProvider store={store}>
          <AppShell />
        </RootStoreProvider>
      </ApplicationConnectionContext.Provider>
    </AppMessageProvider>,
  );
}

describe("Workspace pane drag/swap and main-pane collapse", () => {
  it("swaps panes via CSS order without remounting conversation or workbench DOM nodes", () => {
    const store = createStore();
    const { container } = renderShell(store);

    const main_shell = container.querySelector("main")!;
    const conversation_node = container.querySelector("[data-conversation-area]")!;
    const workbench_node = screen.getByRole("complementary", { name: "资源栏" });

    expect(main_shell.getAttribute("data-pane-order")).toBe("chat-first");
    expect(workbench_node.getAttribute("data-pane-side")).toBe("right");

    // 一键互换按钮切换左右布局
    fireEvent.click(screen.getByRole("button", { name: "互换主对话与工作台位置" }));

    expect(store.navigation.pane_order).toBe("workbench-first");
    expect(main_shell.getAttribute("data-pane-order")).toBe("workbench-first");
    expect(workbench_node.getAttribute("data-pane-side")).toBe("left");
    // 关键约束：DOM 引用完全保持一致，绝不触发 React 重挂载或 iframe 重载。
    expect(container.querySelector("[data-conversation-area]")).toBe(conversation_node);
    expect(screen.getByRole("complementary", { name: "资源栏" })).toBe(workbench_node);

    store.dispose();
  });

  it("supports pointer dragging past midpoint to swap panes and Escape to cancel", () => {
    const store = createStore();
    const { container } = renderShell(store);

    const app_body = container.querySelector("main > div") as HTMLDivElement;
    vi.spyOn(app_body, "getBoundingClientRect").mockReturnValue({
      left: 0,
      top: 0,
      right: 1440,
      bottom: 900,
      width: 1440,
      height: 900,
      x: 0,
      y: 0,
      toJSON: () => ({}),
    });

    const workbench_grip = screen.getByRole("button", { name: "拖动工作台以互换左右位置" });

    // 1. 拖动过中线但按 Esc 取消，顺序不变
    fireEvent.pointerDown(workbench_grip, { button: 0, pointerId: 1, clientX: 1200, clientY: 20 });
    fireEvent.pointerMove(window, { pointerId: 1, clientX: 400, clientY: 24 });
    expect(document.documentElement.dataset.paneDragging).toBe("workbench");
    expect(container.querySelector("[data-pane-drag-overlay]")).not.toBeNull();
    fireEvent.keyDown(window, { key: "Escape" });
    expect(document.documentElement.dataset.paneDragging).toBeUndefined();
    expect(store.navigation.pane_order).toBe("chat-first");

    // 2. 拖动过中线松手完成互换
    fireEvent.pointerDown(workbench_grip, { button: 0, pointerId: 2, clientX: 1200, clientY: 20 });
    fireEvent.pointerMove(window, { pointerId: 2, clientX: 400, clientY: 24 });
    fireEvent.pointerUp(window, { pointerId: 2, clientX: 400, clientY: 24 });
    expect(store.navigation.pane_order).toBe("workbench-first");

    // 3. 再从主对话拖回左侧复原
    const chat_grip = screen.getByRole("button", { name: "拖动主对话区以互换左右位置" });
    fireEvent.pointerDown(chat_grip, { button: 0, pointerId: 3, clientX: 1200, clientY: 20 });
    fireEvent.pointerMove(window, { pointerId: 3, clientX: 400, clientY: 24 });
    fireEvent.pointerUp(window, { pointerId: 3, clientX: 400, clientY: 24 });
    expect(store.navigation.pane_order).toBe("chat-first");

    store.dispose();
  });

  it("mirrors split resize direction when swapped and supports drag-to-hide snap", () => {
    const store = createStore();
    renderShell(store);

    const initial_width = store.navigation.effective_right_sidebar_width;
    const separator = screen.getByRole("separator", { name: "调整资源栏宽度" });

    // 默认在右侧：按 ArrowLeft 增宽资源栏
    fireEvent.keyDown(separator, { key: "ArrowLeft" });
    expect(store.navigation.effective_right_sidebar_width).toBeGreaterThan(initial_width);

    // 互换到左侧后：按 ArrowRight 增宽资源栏（方向镜像）
    act(() => store.setPaneOrder("workbench-first"));
    const swapped_width = store.navigation.effective_right_sidebar_width;
    expect(separator.getAttribute("data-swapped")).toBe("true");
    fireEvent.keyDown(separator, { key: "ArrowRight" });
    expect(store.navigation.effective_right_sidebar_width).toBeGreaterThan(swapped_width);

    // 继续向右拖过主对话折叠阈值松手，自动进入隐藏主对话模式并保留原分割宽度
    const width_before_drag = store.navigation.effective_right_sidebar_width;
    fireEvent.pointerDown(separator, { button: 0, pointerId: 5, clientX: 600, clientY: 300 });
    fireEvent.pointerMove(separator, { pointerId: 5, clientX: 1350, clientY: 300 });
    expect(separator.getAttribute("data-collapse-armed")).toBe("true");
    fireEvent.pointerUp(separator, { pointerId: 5, clientX: 1350, clientY: 300 });
    expect(store.navigation.effective_main_pane_hidden).toBe(true);

    // 点击「显示主对话」恢复后，工作台宽度回归拖动前的分割比例
    fireEvent.click(screen.getByRole("button", { name: "显示主对话" }));
    expect(store.navigation.effective_main_pane_hidden).toBe(false);
    expect(Math.abs(store.navigation.effective_right_sidebar_width - width_before_drag)).toBeLessThanOrEqual(2);

    store.dispose();
  });

  it("isolates pane_order and main_pane_hidden per session so switching sessions never leaks layout", () => {
    const store = createStore();
    const { container } = renderShell(store);

    const conversation_node = container.querySelector("[data-conversation-area]")!;

    // 在 session-1 中互换左右位置并隐藏主对话
    fireEvent.click(screen.getByRole("button", { name: "互换主对话与工作台位置" }));
    expect(store.navigation.pane_order).toBe("workbench-first");
    fireEvent.click(screen.getByRole("button", { name: "暂时隐藏主对话" }));
    expect(store.navigation.effective_main_pane_hidden).toBe(true);
    expect(conversation_node.getAttribute("aria-hidden")).toBe("true");
    expect(screen.getByRole("button", { name: "显示主对话" })).toBeVisible();

    // 收起左侧会话栏后，工作台顶栏自动接管「展开会话栏」导航按钮
    act(() => store.toggleLeftSidebar());
    const workbench = screen.getByRole("complementary", { name: "资源栏" });
    expect(within(workbench).getByRole("navigation", { name: "会话导航操作" })).toBeVisible();
    expect(within(workbench).getByRole("button", { name: "展开会话栏" })).toBeVisible();

    // 切换到 session-2：session-2 保持自身默认布局（主对话居左且可见），不受 session-1 影响
    act(() => store.navigation.selectSession("session-2"));
    expect(store.navigation.selected_session_id).toBe("session-2");
    expect(store.navigation.pane_order).toBe("chat-first");
    expect(store.navigation.effective_main_pane_hidden).toBe(false);
    expect(conversation_node.getAttribute("aria-hidden")).toBeNull();

    // 切回 session-1：仍保留 session-1 自己的专注工作台与左右顺序记忆
    act(() => store.navigation.selectSession("session-1"));
    expect(store.navigation.pane_order).toBe("workbench-first");
    expect(store.navigation.effective_main_pane_hidden).toBe(true);

    // 点击新建会话（选择草稿）显示默认双栏草稿
    act(() => store.navigation.selectDraft("unbound"));
    expect(store.navigation.pane_order).toBe("chat-first");
    expect(store.navigation.effective_main_pane_hidden).toBe(false);

    // 快捷键 Cmd+Shift+\ 在当前会话内隐藏与恢复
    fireEvent.keyDown(window, { metaKey: true, shiftKey: true, code: "Backslash" });
    expect(store.navigation.effective_main_pane_hidden).toBe(true);
    fireEvent.keyDown(window, { metaKey: true, shiftKey: true, code: "Backslash" });
    expect(store.navigation.effective_main_pane_hidden).toBe(false);

    // 快捷键 Cmd+Alt+\ 互换当前会话位置
    fireEvent.keyDown(window, { metaKey: true, altKey: true, code: "Backslash" });
    expect(store.navigation.pane_order).toBe("workbench-first");

    // 恢复默认布局同时复位当前会话顺序与隐藏状态
    act(() => {
      store.setMainPaneHidden(true);
      store.resetSidebarLayout();
    });
    expect(store.navigation.pane_order).toBe("chat-first");
    expect(store.navigation.main_pane_hidden).toBe(false);
    expect(store.navigation.left_sidebar_open).toBe(true);
    expect(store.navigation.right_sidebar_open).toBe(true);

    store.dispose();
  });
});
