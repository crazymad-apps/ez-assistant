import { sidebarFixture } from "../support/sidebarFixture";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { ApprovalSnapshot, ApplicationSnapshot, SessionSummary } from "@ez-assistant/protocol";
import { RootStore } from "../../src/stores/RootStore";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";
import { AppShell } from "../../src/app/AppShell";
import { AppMessageProvider } from "../../src/components/AppMessage";
import { ApplicationConnectionContext } from "../../src/features/runtime-access/ApplicationConnectionContext";
import type { ApplicationConnectionStore } from "../../src/features/runtime-access/ApplicationConnectionStore";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("AppShell session header", () => {
  it("shows center health independently and clears it on recovery without reconnecting", () => {
    const store = storeWithSessions();
    store.local_connection.markConnected("fixture", {
      mode: "enterprise", min_compatible_version: "0.28.0", runtime_version: "0.32.1",
      max_command_bytes: 65536, max_attachment_bytes: null, sse: true, streaming_upload: true, features: [],
    });
    store.local_connection.setCenterAvailability(false);
    renderShell(store);
    expect(screen.getByText("企业中心暂不可达，正在自动检查连接。本地会话仍可使用。")).toBeVisible();
    expect(screen.queryByRole("button", { name: "重新连接" })).not.toBeInTheDocument();
    act(() => store.local_connection.setCenterAvailability(true));
    expect(screen.queryByText(/企业中心暂不可达/)).not.toBeInTheDocument();
    expect(store.local_connection.state).toBe("connected");
    store.dispose();
  });

  it("keeps global pending work reachable when the entire left sidebar is collapsed", () => {
    const store = storeWithSessions();
    store.pending_notifications.setConnection("fixture", true);
    store.pending_notifications.ingest({ sequence: 1, emitted_at_ms: 1, event: {
      type: "approval_requested",
      approval: { approval_id: "a", session_id: "other", run_id: "run", subject: { type: "shell", tool_name: "shell" } } as ApprovalSnapshot,
    } });
    store.pending_notifications.dismissHint();
    renderShell(store);
    fireEvent.click(screen.getByRole("button", { name: "收起会话栏" }));
    expect(within(screen.getByLabelText("会话标题栏")).getByRole("button", { name: "待处理 1" })).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "待处理 1" }));
    expect(screen.getByRole("menuitem", { name: "需要审批：shell" })).toBeVisible();
    store.dispose();
  });

  it("uses local column headers instead of the old full-width title bar", () => {
    renderShell(storeWithSessions());

    expect(within(screen.getByRole("complementary", { name: "会话导航" })).getByRole("navigation", { name: "会话导航操作" })).toBeVisible();
    expect(screen.queryByText(`v${__APP_VERSION__}`)).not.toBeInTheDocument();
    expect(screen.getByLabelText("会话标题栏")).toBeInTheDocument();
  });

  it("opens settings from the sidebar and restores focus after closing", async () => {
    const store = storeWithSessions();
    renderShell(store);

    const opener = screen.getByRole("button", { name: "账号与 Runtime" });
    opener.focus();
    fireEvent.click(opener);
    fireEvent.click(screen.getByRole("menuitem", { name: "设置" }));
    await screen.findByRole("dialog", { name: "设置" });
    fireEvent.click(screen.getByRole("button", { name: "关闭设置" }));

    await waitFor(() => expect(opener).toHaveFocus());
  });

  it("keeps account actions in the bottom menu without the removed Host address", () => {
    const store = storeWithSessions();
    store.connection.markConnected("instance-1", {
      mode: "personal", min_compatible_version: "0.28.0", runtime_version: "0.28.0",
      max_command_bytes: 64 * 1024, max_attachment_bytes: null, sse: true,
      streaming_upload: true, features: [],
    });
    const show_password = vi.fn();
    const open_web = vi.fn();
    const request_logout = vi.fn();
    const retry = vi.spyOn(store, "retryLocalConnection").mockImplementation(() => undefined);
    renderShell(store, {
      desktop: true, account_label: "测试用户", host_label: "本机 Host",
      session: { identity: { display_name: "测试用户" } } as ApplicationConnectionStore["session"],
      showPassword: show_password, openWeb: open_web, requestLogout: request_logout,
    });

    const account = screen.getByRole("button", { name: "账号与 Runtime" });
    fireEvent.click(account);
    const menu = screen.getByRole("menu", { name: "账号菜单" });
    expect(within(menu).getByText("测试用户")).toBeVisible();
    expect(within(menu).queryByText("本机 Host")).not.toBeInTheDocument();
    fireEvent.click(within(menu).getByRole("menuitem", { name: "修改密码" }));
    expect(show_password).toHaveBeenCalled();

    fireEvent.click(account);
    fireEvent.click(screen.getByRole("menuitem", { name: "打开 Web 端" }));
    expect(open_web).toHaveBeenCalled();

    store.connection.markDisconnected("连接中断");
    fireEvent.click(account);
    fireEvent.click(within(screen.getByRole("menu", { name: "账号菜单" })).getByRole("menuitem", { name: "重新连接" }));
    expect(retry).toHaveBeenCalled();
    fireEvent.click(account);
    fireEvent.click(screen.getByRole("menuitem", { name: "退出登录" }));
    expect(request_logout).toHaveBeenCalled();
  });

  it("renames inline without restoring the removed idle status tag", () => {
    const store = storeWithSessions();
    const rename = vi.spyOn(store, "renameSession").mockResolvedValue(true);
    renderShell(store);

    expect(screen.getByLabelText("会话标题栏")).not.toHaveTextContent("空闲");
    fireEvent.click(within(screen.getByLabelText("会话标题栏")).getByRole("button", { name: "First session" }));
    const input = screen.getByRole("textbox", { name: "会话标题" });
    fireEvent.change(input, { target: { value: "Renamed session" } });
    fireEvent.keyDown(input, { key: "Enter" });

    expect(rename).toHaveBeenCalledWith("session-1", "Renamed session");
  });

  // v0.34.0 F03：旧主控删除后，协作会话顶栏不再提供「主控代理」开关。
  it("no longer offers a controller proxy switch for collaboration sessions", () => {
    const store = new RootStore();
    const snapshot = applicationSnapshot();
    snapshot.session_groups[0].sessions[0] = {
      ...snapshot.session_groups[0].sessions[0],
      proxy: {
        controller_session_id: "controller-session",
        changed_at_ms: 2,
      },
    };
    snapshot.controller_availability = {
      status: "available",
      session_id: "controller-session",
    };
    store.projection.applyApplicationSnapshot({ observed_sequence: 1, value: snapshot });
    store.navigation.selectSession("session-1");
    renderShell(store);

    expect(screen.queryByText("主控代理")).not.toBeInTheDocument();
    expect(screen.queryByRole("switch", { name: "主控代理" })).not.toBeInTheDocument();
  });

  it("does not duplicate output hosting state in the session header", () => {
    const store = new RootStore();
    const snapshot = applicationSnapshot();
    snapshot.session_groups[0].sessions[0] = {
      ...snapshot.session_groups[0].sessions[0]!,
      role: "controller",
      pc_output_hosting: { device_id: "device-1", device_name: "客厅终端" },
    };
    snapshot.controller_availability = { status: "available", session_id: "session-1" };
    store.projection.applyApplicationSnapshot({ observed_sequence: 1, value: snapshot });
    store.navigation.selectSession("session-1");
    renderShell(store);

    expect(within(screen.getByLabelText("会话标题栏")).queryByRole("button", {
      name: "PC 输出已托管至 客厅终端",
    })).not.toBeInTheDocument();
  });

  it("does not finish title editing when Enter only confirms input method composition", () => {
    const store = storeWithSessions();
    const rename = vi.spyOn(store, "renameSession").mockResolvedValue(true);
    renderShell(store);

    fireEvent.click(within(screen.getByLabelText("会话标题栏")).getByRole("button", { name: "First session" }));
    const input = screen.getByRole("textbox", { name: "会话标题" });
    fireEvent.compositionStart(input);
    fireEvent.change(input, { target: { value: "New title" } });
    fireEvent.compositionEnd(input);
    fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });

    expect(rename).not.toHaveBeenCalled();
    expect(input).toHaveValue("New title");

    fireEvent.keyUp(input, { key: "Enter", keyCode: 13 });
    fireEvent.keyDown(input, { key: "Enter", keyCode: 13 });
    expect(rename).toHaveBeenCalledWith("session-1", "New title");
  });

  it("switches recent sessions and keeps pin/archive in one more menu", () => {
    const store = storeWithSessions();
    const select = vi.spyOn(store, "selectSession").mockResolvedValue();
    const pin = vi.spyOn(store, "setSessionPinned").mockResolvedValue(true);
    const archive = vi.spyOn(store, "archiveSession").mockResolvedValue(true);
    renderShell(store);

    fireEvent.click(screen.getByRole("button", { name: "选择最近会话" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "Second session" }));
    expect(select).toHaveBeenCalledWith("session-2", null);

    fireEvent.click(screen.getByRole("button", { name: "更多会话操作" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "置顶" }));
    expect(pin).toHaveBeenCalledWith("session-1", true);

    fireEvent.click(screen.getByRole("button", { name: "更多会话操作" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "归档会话" }));
    expect(archive).toHaveBeenCalledWith("session-1");
  });

  it("separates session actions with a standalone non-focusable line", () => {
    renderShell(storeWithSessions());

    fireEvent.click(screen.getByRole("button", { name: "更多会话操作" }));
    const menu = screen.getByRole("menu", { name: "会话操作" });
    const separator = within(menu).getByRole("separator");
    const export_action = within(menu).getByRole("menuitem", { name: "导出 Markdown" });
    const clear_action = within(menu).getByRole("menuitem", { name: "清空会话历史…" });

    expect(separator).toHaveAttribute("aria-orientation", "horizontal");
    expect(separator.tabIndex).toBe(-1);
    expect(separator.previousElementSibling).toBe(export_action);
    expect(separator.nextElementSibling).toBe(clear_action);
    expect(clear_action).toBeDisabled();
    export_action.focus();
    fireEvent.keyDown(export_action, { key: "ArrowDown" });
    const next_action = within(menu).getByRole("menuitem", { name: "置顶" });
    expect(next_action).toHaveFocus();
    fireEvent.keyDown(next_action, { key: "ArrowUp" });
    expect(export_action).toHaveFocus();
  });

  it("keeps the resource toggle beside the session more button while the sidebar opens and closes", () => {
    vi.spyOn(window, "innerWidth", "get").mockReturnValue(1400);
    const store = storeWithSessions();
    store.navigation.setViewportWidth(1400);
    renderShell(store);

    const header = screen.getByLabelText("会话标题栏");
    const more = within(header).getByRole("button", { name: "更多会话操作" });
    const collapse = within(header).getByRole("button", { name: "收起资源栏" });
    expect(more.compareDocumentPosition(collapse) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(within(screen.getByRole("complementary", { name: "资源栏" })).queryByRole("button", {
      name: "收起资源栏",
    })).not.toBeInTheDocument();

    fireEvent.click(collapse);

    expect(store.navigation.right_sidebar_open).toBe(false);
    expect(within(header).getByRole("button", { name: "展开资源栏" })).toBeVisible();
  });

  it("keeps the left sidebar in place in a narrow window and animates manual collapse", () => {
    vi.spyOn(window, "innerWidth", "get").mockReturnValue(720);
    const store = storeWithSessions();
    store.navigation.setViewportWidth(720);
    renderShell(store);

    const sidebar = document.querySelector('aside[data-shell-sidebar="left"]');
    expect(sidebar).toHaveAttribute("data-shell-open", "true");
    expect(screen.getByRole("complementary", { name: "会话导航" })).toBeVisible();
    expect(store.navigation.selected_session_id).toBe("session-1");
    fireEvent.click(screen.getByRole("button", { name: "收起会话栏" }));
    expect(sidebar).toHaveAttribute("data-shell-open", "false");
    expect(sidebar).toHaveAttribute("inert");
    expect(within(screen.getByLabelText("会话标题栏")).getByRole("button", { name: "展开会话栏" })).toBeVisible();
    expect(store.navigation.selected_session_id).toBe("session-1");
  });

  it("resizes the visible sidebar with separator keyboard semantics and restores defaults", () => {
    vi.spyOn(window, "innerWidth", "get").mockReturnValue(1400);
    const store = storeWithSessions();
    store.navigation.setViewportWidth(1400);
    renderShell(store);

    const separator = screen.getByRole("separator", { name: "调整会话栏宽度" });
    expect(separator).toHaveAttribute("aria-valuenow", "286");
    fireEvent.keyDown(separator, { key: "ArrowRight" });
    expect(store.navigation.left_sidebar_width).toBe(294);
    fireEvent.keyDown(separator, { key: "ArrowRight", shiftKey: true });
    expect(store.navigation.left_sidebar_width).toBe(318);
    fireEvent.keyDown(separator, { key: "Home" });
    expect(store.navigation.left_sidebar_width).toBe(220);
    fireEvent.doubleClick(separator);
    expect(store.navigation.left_sidebar_width).toBe(286);

    store.navigation.setSidebarWidth("right", 400);
    fireEvent.click(screen.getByRole("button", { name: "更多会话操作" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "恢复默认布局" }));
    expect(store.navigation.left_sidebar_open).toBe(true);
    expect(store.navigation.right_sidebar_open).toBe(true);
    expect(store.navigation.right_sidebar_width).toBe(380);
  });

  it("updates sidebar width immediately while pointer dragging", () => {
    vi.spyOn(window, "innerWidth", "get").mockReturnValue(1400);
    const store = storeWithSessions();
    store.navigation.setViewportWidth(1400);
    renderShell(store);

    const separator = screen.getByRole("separator", { name: "调整会话栏宽度" });
    const captured = new Set<number>();
    Object.defineProperties(separator, {
      setPointerCapture: { value: (pointer_id: number) => captured.add(pointer_id) },
      hasPointerCapture: { value: (pointer_id: number) => captured.has(pointer_id) },
      releasePointerCapture: { value: (pointer_id: number) => captured.delete(pointer_id) },
    });

    fireEvent.pointerDown(separator, { button: 0, clientX: 300, pointerId: 7 });
    expect(document.documentElement).toHaveAttribute("data-sidebar-resizing", "left");
    fireEvent.pointerMove(separator, { clientX: 332, pointerId: 7 });
    expect(store.navigation.left_sidebar_width).toBe(318);
    fireEvent.pointerUp(separator, { clientX: 332, pointerId: 7 });
    expect(document.documentElement).not.toHaveAttribute("data-sidebar-resizing");
  });

  it("resizes only the resource rail and retains its active tab while hidden", () => {
    vi.spyOn(window, "innerWidth", "get").mockReturnValue(1400);
    const store = storeWithSessions();
    store.navigation.setViewportWidth(1400);
    store.resource_workspace.openBrowser();
    renderShell(store);

    const separator = screen.getByRole("separator", { name: "调整资源栏宽度" });
    fireEvent.keyDown(separator, { key: "ArrowLeft" });
    expect(store.navigation.effective_right_sidebar_width).toBe(434);
    expect(store.navigation.left_sidebar_width).toBe(286);
    fireEvent.keyDown(separator, { key: "End" });
    expect(store.navigation.effective_right_sidebar_width).toBe(614);
    expect(store.navigation.left_sidebar_width).toBe(286);

    fireEvent.click(screen.getByRole("button", { name: "收起资源栏" }));
    expect(screen.queryByRole("complementary", { name: "资源栏" })).not.toBeInTheDocument();
    expect(document.querySelector('aside[data-shell-sidebar="right"]')).toHaveAttribute("data-shell-open", "false");
    expect(store.resource_workspace.active_tab_key).toBe("browser:browser-1");

    fireEvent.click(screen.getByRole("button", { name: "展开资源栏" }));
    expect(screen.getByRole("tab", { name: "新标签页" })).toHaveAttribute("aria-selected", "true");
  });

  it("previews the exact runtime impact before permanently deleting a session", async () => {
    const store = storeWithSessions();
    const prepared = {
      session: applicationSnapshot().session_groups[0].sessions[0]!,
      impact: {
        message_count: 12,
        run_count: 3,
        child_task_count: 2,
        attachment_count: 1,
      },
      confirmation_token: "delete-confirmation",
      expires_at_ms: Date.now() + 60_000,
    };
    const prepare = vi.spyOn(store, "prepareDeleteSession").mockResolvedValue(prepared);
    const remove = vi.spyOn(store, "deleteSession").mockResolvedValue(true);
    renderShell(store);

    fireEvent.click(screen.getByRole("button", { name: "更多会话操作" }));
    fireEvent.click(screen.getByRole("menuitem", { name: "永久删除" }));
    await screen.findByRole("dialog", { name: "永久删除这个会话？" });

    expect(prepare).toHaveBeenCalledWith("session-1");
    expect(screen.getByText(/12 条消息.*3 条运行记录.*2 个子任务.*1 个附件引用/)).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "永久删除" }));
    await waitFor(() => expect(remove).toHaveBeenCalledWith(prepared));
  });

  it("docks the selected child task directly below the main session header", () => {
    const store = storeWithSessions();
    store.live_execution.child_tasks.set(JSON.stringify(["session-1", "child-1"]), {
      inherited: false,
      body_unavailable: false,
      child_task_id: "child-1",
      session_id: "session-1",
      parent_run_id: "run-1",
      parent_tool_call_id: "call-1",
      title: "检查恢复与一致性",
      status: "completed",
      variant: "build",
      cancel_requested: false,
      final_text: "检查完成",
      error: null,
      created_at_ms: 2,
      started_at_ms: 3,
      finished_at_ms: 4,
    });
    store.navigation.openChildTask("child-1");
    renderShell(store);

    const main_header = screen.getByLabelText("会话标题栏");
    const child_header = screen.getByRole("region", { name: "子任务标题栏" });
    expect(main_header.compareDocumentPosition(child_header) & Node.DOCUMENT_POSITION_FOLLOWING).not.toBe(0);
    expect(child_header).toHaveTextContent("检查恢复与一致性");
    expect(child_header).toHaveTextContent("已完成");
    expect(screen.queryByText("子 Agent", { exact: true })).not.toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "返回主会话" }));
    expect(store.navigation.selected_child_task_id).toBeNull();
  });
});

function renderShell(store: RootStore, overrides: Partial<ApplicationConnectionStore> = {}) {
  const connection = {
    account_label: "个人用户", host_label: "本地 Host", pending: false,
    current: store, phase: "workspace", desktop: false, session: null, web_pending: false,
    updates: { visible: false },
    requestLogout: vi.fn(), showPassword: vi.fn(), openWeb: vi.fn(),
    ...overrides,
  } as unknown as ApplicationConnectionStore;
  return render(
    <AppMessageProvider><ApplicationConnectionContext.Provider value={connection}>
      <RootStoreProvider store={store}><AppShell /></RootStoreProvider>
    </ApplicationConnectionContext.Provider></AppMessageProvider>,
  );
}

function storeWithSessions(): RootStore {
  const store = new RootStore();
  store.projection.applyApplicationSnapshot({
    observed_sequence: 1,
    value: applicationSnapshot(),
  });
  store.navigation.selectSession("session-1");
  return store;
}

function applicationSnapshot(): ApplicationSnapshot {
  return {
    runtime_lifecycle: "running",
    ...sidebarFixture({ active_next: null, archived_next: null, active: [
      sessionSummary("session-1", "First session", 2),
      sessionSummary("session-2", "Second session", 1),
    ], archived: [] }),

    configuration: {
      config_path: null,
      revision: "fixture-revision",
      state: "ready",
      schema_version: 1,
      issues: [],
    },
    providers: [], model_settings: { default_model: null, vision_model: null },
    workspaces: [],


    controller_availability: { status: "unavailable" },
    additional_controller_count: 0,
    capabilities: {
      conversation_paging: true, mcp_tools: true, mcp_management: true, session_commands: true, user_message_edit: false,
      tool_detail: true,
      queue_control: true,
      approval_queue: true,
      child_task_view: true,
      conversation_search: true,
    },
  };
}

function sessionSummary(session_id: string, title: string, updated_at_ms: number): SessionSummary {
  return {
    session_id,
    title,
    model_selection: { source: 'local' as const, provider_instance_id: "provider-1", model_id: "fixture" },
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
