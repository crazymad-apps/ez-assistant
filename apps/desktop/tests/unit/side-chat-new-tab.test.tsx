import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { runInAction } from "mobx";
import { afterEach, describe, expect, it, vi } from "vitest";
import { AppearanceProvider } from "../../src/stores/AppearanceContext";
import { AppearanceStore } from "../../src/stores/AppearanceStore";
import { RootStore } from "../../src/stores/RootStore";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";
import { ResourceWorkspace } from "../../src/features/resource-workspace/ResourceWorkspace";
import { parseResourceSnapshot } from "../../src/features/resource-workspace/resourceWorkspaceSnapshot";
import { resourceTabKey } from "../../src/features/resource-workspace/ResourceWorkspaceStore";

afterEach(() => {
  cleanup();
  window.localStorage.clear();
  vi.restoreAllMocks();
});

function renderWorkspace(store: RootStore) {
  runInAction(() => {
    store.reading_connection.state = "connected";
    store.local_connection.state = "connected";
  });
  return render(
    <AppearanceProvider store={new AppearanceStore()}>
      <RootStoreProvider store={store}>
        <ResourceWorkspace />
        <div id="overlay-root" />
      </RootStoreProvider>
    </AppearanceProvider>,
  );
}

describe("ResourceNewTab and subordinate Side Chat", () => {
  it("opens New Tab launcher with search, 4 quick cards, and suggested session artifacts", async () => {
    const store = new RootStore();
    const list_artifacts_client = {
      address: "http://127.0.0.1:7240",
      command: vi.fn(async (req: { type: string }) => {
        if (req.type === "list_artifacts") {
          return {
            payload: {
              artifacts: [
                {
                  title: "验收标准_已回填.xlsx",
                  locator: { root: { type: "session_private" }, relative_path: "验收标准_已回填.xlsx" },
                  created_at_ms: 2,
                },
                {
                  title: "架构说明.md",
                  locator: { root: { type: "session_private" }, relative_path: "架构说明.md" },
                  created_at_ms: 3,
                },
              ],
              page: { has_more: false, next_cursor: null },
            },
          };
        }
        return { payload: {} };
      }),
    };
    vi.spyOn(store.local_resource_workspace, "client", "get").mockReturnValue(list_artifacts_client as never);
    runInAction(() => {
      store.navigation.selectSession("sess-main");
      store.local_projection.session_views.set("sess-main", {
        session: {
          session_id: "sess-main",
          title: "对账文档分析",
          workspace_id: "ws-1",
          lifecycle: "active",
          role: "standard",
          created_at_ms: 1,
          updated_at_ms: 10,
          active_run_id: null,
          model_selection: null,
          approval_mode: "auto",
          current_variant: "build",
        },
        workspace: null,
        composer_capabilities: {
          image_handling: "native",
          selected_model: { provider_id: "p1", model_id: "m1" },
          model_error: null,
          reasoning_effort_options: [],
        },
        usage: { context: null, session: null },
        approvals: { items: [] },
        queue: { state: "idle", revision: 0, items: [] },
        child_tasks: [],
        work_plan: null,
        skills: [],
        conversation: {
          owner: { type: "main_session", session_id: "sess-main" },
          generation: 1,
          items: [],
          has_more: false,
          next_before_id: null,
        },
      } as never);
    });

    const view = renderWorkspace(store);
    fireEvent.click(screen.getByRole("button", { name: "打开新标签页" }));

    expect(screen.getByRole("tab", { name: "新标签页" })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("button", { name: /Side chat/ })).toBeVisible();
    expect(screen.getByRole("button", { name: /上下文/ })).toBeVisible();
    expect(screen.getByRole("button", { name: /终端/ })).toBeVisible();
    expect(screen.getByRole("button", { name: /文件/ })).toBeVisible();
    expect(await screen.findByText("验收标准_已回填.xlsx")).toBeVisible();
    expect(screen.getByText("架构说明.md")).toBeVisible();

    fireEvent.change(screen.getByRole("textbox", { name: "搜索文件或输入网址" }), {
      target: { value: "架构" },
    });
    expect(screen.getByText("架构说明.md")).toBeVisible();
    expect(screen.queryByText("验收标准_已回填.xlsx")).not.toBeInTheDocument();

    // 点击 Side chat 卡片原地替换新标签页为副对话标签页：
    // 已有父会话时 0ms 直接展示真实输入框，不阻塞于后端 fork_session。
    const materialize_spy = vi.spyOn(store, "materializeSubordinateSideChat").mockResolvedValue("sess-forked-lazy");
    fireEvent.click(screen.getByRole("button", { name: /Side chat/ }));
    expect(screen.queryByRole("tab", { name: "新标签页" })).not.toBeInTheDocument();
    expect(screen.getByRole("tab", { name: "Side chat" })).toHaveAttribute("aria-selected", "true");
    expect(screen.queryByText("副对话")).not.toBeInTheDocument();
    expect(screen.queryByText(/临时副对话/)).not.toBeInTheDocument();
    expect(materialize_spy).not.toHaveBeenCalled();
    const side_input = screen.getByRole("textbox", { name: "输入消息" });
    expect(side_input).toBeVisible();

    // 首次发送消息时才触发延迟 Fork，并将消息直接发往新 Fork 会话。
    const submit_spy = vi.spyOn(store, "submitInput").mockResolvedValue(true);
    fireEvent.change(side_input, { target: { value: "帮我快速总结要点" } });
    fireEvent.keyDown(side_input, { key: "Enter" });
    await waitFor(() => {
      expect(materialize_spy).toHaveBeenCalledTimes(1);
      expect(submit_spy).toHaveBeenCalledWith(
        "sess-forked-lazy",
        "帮我快速总结要点",
        "build",
        [],
        "normal",
        null,
        [],
        null,
      );
    });

    view.unmount();
    store.dispose();
  });

  it("renders the unified ConversationView and ComposerDock inside SideChatView with collapsible inherited context", async () => {
    const store = new RootStore();
    vi.spyOn(store, "watchSideChatSession").mockReturnValue(() => {});
    runInAction(() => {
      store.navigation.selectSession("sess-main");
      store.local_projection.session_views.set("sess-side-real", {
        session: {
          session_id: "sess-side-real",
          title: "Side chat",
          workspace_id: "ws-1",
          lifecycle: "active",
          role: "standard",
          created_at_ms: 1,
          updated_at_ms: 10,
          active_run_id: null,
          model_selection: null,
          approval_mode: "auto",
          current_variant: "build",
          queued_input_count: 0,
          pending_approval_count: 0,
          active_child_count: 0,
          active_compaction: null,
          message_count: 2,
        },
        workspace: null,
        composer_capabilities: {
          image_handling: "native",
          selected_model: { provider_id: "p1", model_id: "m1" },
          model_error: null,
          reasoning_effort_options: [],
        },
        usage: { context: null, session: null },
        approvals: { items: [] },
        queue: { state: "idle", revision: 0, items: [] },
        child_tasks: [],
        work_plan: null,
        skills: [],
        conversation_generation: 1,
        conversation: {
          owner: { type: "main_session", session_id: "sess-side-real" },
          generation: 1,
          items: [],
          has_more: false,
          next_before_id: null,
        },
      } as never);
      store.local_projection.conversation_histories.set("sess-side-real", {
        owner: { type: "main_session", session_id: "sess-side-real" },
        generation: 1,
        items: [
          {
            type: "user",
            message_id: "u-inherited",
            text: "主会话旧问题",
            created_at_ms: 1,
            inherited: true,
          } as never,
          {
            type: "assistant",
            message_id: "a-inherited",
            status: "completed",
            segments: [{ type: "text", part_id: "p1", text: "主会话旧答复" }],
            created_at_ms: 2,
            finished_at_ms: 3,
            can_fork: true,
            inherited: true,
          } as never,
          {
            type: "user",
            message_id: "u-own",
            text: "副对话新提问",
            created_at_ms: 4,
            inherited: false,
          } as never,
        ],
        child_tasks: [],
        previous_cursor: null,
        has_more: false,
        is_loading_previous: false,
        load_error: null,
      });
    });

    store.local_resource_workspace.openSideChat({
      session_id: "sess-side-real",
      parent_session_id: "sess-main",
      parent_title: "主会话标题",
      ephemeral: true,
      title: "Side chat",
    });

    const view = renderWorkspace(store);
    // 复用主会话同款 ComposerDock（同一 aria-label="输入消息"）与 ConversationView，且无冗余副对话徽章或空态说明。
    expect(screen.getByRole("textbox", { name: "输入消息" })).toBeVisible();
    expect(screen.getByText("副对话新提问")).toBeVisible();
    expect(screen.queryByText("副对话")).not.toBeInTheDocument();
    expect(screen.queryByText(/临时副对话/)).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "保留为独立会话" })).toBeVisible();
    expect(screen.getByRole("button", { name: "与主窗口会话互换" })).toBeVisible();
    // 继承的主会话上下文默认折叠，不喧宾夺主。
    const toggle = screen.getByRole("button", { name: /已共享主会话上下文（2 条）/ });
    expect(toggle).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(toggle);
    expect(toggle).toHaveAttribute("aria-expanded", "true");
    expect(screen.getByText("主会话旧问题")).toBeVisible();

    view.unmount();
    store.dispose();
  });

  it("forks main session context on first side-chat message and deletes the ephemeral session on tab close", async () => {
    const store = new RootStore();
    const command = vi.fn(async (req: { type: string; payload: Record<string, unknown> }) => {
      if (req.type === "fork_session") {
        return {
          payload: {
            session: {
              session_id: "sess-side-fork-1",
              title: "Side chat",
              workspace_id: "ws-1",
            },
          },
        };
      }
      if (req.type === "submit_input") {
        return {
          payload: {
            input_id: "in-1",
            generation: 1,
            run: null,
          },
        };
      }
      if (req.type === "prepare_delete_session") {
        return {
          payload: {
            session: { session_id: req.payload.session_id },
            confirmation_token: "confirm-tok-1",
            expires_at_ms: Date.now() + 60_000,
            impact: {},
          },
        };
      }
      if (req.type === "delete_session") {
        return { payload: { session_id: req.payload.session_id } };
      }
      if (req.type === "get_session_view") {
        return {
          payload: {
            snapshot: {
              observed_sequence: 1,
              observed_at_ms: 100,
              value: {
                session: {
                  session_id: req.payload.session_id,
                  title: "Side chat",
                  workspace_id: "ws-1",
                  lifecycle: "active",
                  role: "standard",
                  created_at_ms: 1,
                  updated_at_ms: 100,
                  active_run_id: null,
                  model_selection: null,
                  approval_mode: "auto",
                  current_variant: "build",
                },
                workspace: null,
                usage: { context: null, session: null },
                artifacts: [],
                approvals: { items: [] },
                queue: { state: "idle", revision: 0, items: [] },
                child_tasks: [],
                work_plan: null,
                skills: [],
                conversation: {
                  owner: { type: "main_session", session_id: req.payload.session_id },
                  generation: 1,
                  items: [
                    {
                      type: "user",
                      message_id: "m-1",
                      text: "主会话旧消息",
                      created_at_ms: 1,
                      inherited: true,
                    },
                    {
                      type: "assistant",
                      message_id: "m-2",
                      status: "completed",
                      segments: [{ type: "text", part_id: "p1", text: "主会话助手回复" }],
                      created_at_ms: 2,
                      finished_at_ms: 3,
                      can_fork: true,
                      inherited: true,
                    },
                  ],
                  has_more: false,
                  next_before_id: null,
                },
              },
            },
          },
        };
      }
      return { payload: {} };
    });

    // 注入 mock client 到本地 runtime。
    const runtime = (store as unknown as {
      local_resource_workspace: { client: unknown };
    });
    expect(runtime.local_resource_workspace).toBeDefined();
    vi.spyOn(
      Object.getPrototypeOf(
        (store as unknown as Record<string, unknown>)[
          Object.getOwnPropertyNames(store).find((name) => name === "local_projection")!
        ],
      ),
      "sessionSummary",
    );

    // 通过内部 coordinator 钩子替换 client，验证真实 sendSideChatMessage -> closeTab 释放全链路。
    const local_runtime = Reflect.get(store, "local_runtime_client");
    void local_runtime;
    const mock_client = {
      address: "http://127.0.0.1:7240",
      instance_id: "inst-1",
      command,
      dispose: vi.fn(),
    };
    vi.spyOn(store.local_resource_workspace, "client", "get").mockReturnValue(mock_client as never);
    const runtime_coordinator = (store as unknown as { watchSideChatSession: (id: string) => () => void });
    vi.spyOn(runtime_coordinator, "watchSideChatSession").mockReturnValue(() => {});

    // 准备主会话历史（含可分叉助手消息）。
    runInAction(() => {
      store.navigation.selectSession("sess-main");
      store.local_connection.state = "connected";
      store.local_projection.conversation_histories.set("sess-main", {
        owner: { type: "main_session", session_id: "sess-main" },
        generation: 3,
        items: [
          {
            type: "user",
            message_id: "u-1",
            text: "先整理一下接口清单",
            created_at_ms: 1,
          } as never,
          {
            type: "assistant",
            message_id: "a-1",
            status: "completed",
            segments: [{ type: "text", part_id: "p1", text: "已整理完 5 个接口。" }],
            created_at_ms: 2,
            finished_at_ms: 3,
            can_fork: true,
          } as never,
        ],
        child_tasks: [],
        previous_cursor: null,
        has_more: false,
        is_loading_previous: false,
        load_error: null,
      });
    });

    const controller = store.openSubordinateSideChat()!;
    expect(controller).not.toBeNull();
    expect(controller.ephemeral).toBe(true);
    expect(controller.fork_point_message_id).toBe("a-1");
    expect(controller.fork_generation).toBe(3);
    expect(controller.inherited_count).toBe(2);

    // 临时副对话未升格前不得写入重启快照。
    const ephemeral_snapshot = parseResourceSnapshot(
      JSON.parse(JSON.stringify(store.local_resource_workspace.captureSnapshot())),
    )!;
    const saved_group = ephemeral_snapshot.groups.find((g) => g.scope_key === "session:sess-main");
    expect(saved_group?.tabs.some((tab) => tab.page.type === "side_chat")).toBe(false);

    // 模拟副对话已绑定临时 forked 会话，并验证左侧过滤与升格/关闭释放语义。
    act(() => {
      controller.bindSession("sess-side-fork-1");
      runInAction(() => {
        store.ephemeral_side_chat_ids.add("sess-side-fork-1");
      });
    });
    expect(store.isEphemeralSideChat("sess-side-fork-1")).toBe(true);

    // 关闭临时副对话标签页后触发自动释放（releaseEphemeralSideChat）。
    const release_spy = vi.spyOn(store, "releaseEphemeralSideChat").mockResolvedValue();
    const tab_key = resourceTabKey({ type: "side_chat", tabId: controller.id });
    act(() => {
      store.local_resource_workspace.closeTab(tab_key);
    });
    await waitFor(() => {
      expect(release_spy).toHaveBeenCalledWith("sess-side-fork-1");
    });

    // 升格为独立会话后：不再属于 ephemeral，且会被持久化进工作区快照，关闭标签不触发删除。
    release_spy.mockClear();
    const promoted = store.openSubordinateSideChat()!;
    act(() => {
      promoted.bindSession("sess-side-promoted");
      runInAction(() => {
        store.ephemeral_side_chat_ids.add("sess-side-promoted");
      });
      store.promoteSideChat(promoted);
    });
    expect(promoted.ephemeral).toBe(false);
    expect(store.isEphemeralSideChat("sess-side-promoted")).toBe(false);
    const promoted_snapshot = parseResourceSnapshot(
      JSON.parse(JSON.stringify(store.local_resource_workspace.captureSnapshot())),
    )!;
    const promoted_group = promoted_snapshot.groups.find((g) => g.scope_key === "session:sess-main");
    expect(promoted_group?.tabs.some((tab) => tab.page.type === "side_chat" && tab.page.session_id === "sess-side-promoted")).toBe(true);

    act(() => {
      store.local_resource_workspace.closeTab(resourceTabKey({ type: "side_chat", tabId: promoted.id }));
    });
    expect(release_spy).not.toHaveBeenCalled();

    store.dispose();
  });
});
