import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { ActivityInboxStore, ActivityNotificationBell } from "../../src/features/notifications";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";
import type { RootStore } from "../../src/stores/RootStore";
import { MokiWanderProvider, useMokiWander } from "../../src/components/MokiWander";
import { getSprintRunway } from "../../src/components/MokiWander/routePlanner";

afterEach(() => {
  cleanup();
});

function createInbox(options?: { viewing?: boolean }) {
  let time = 1_700_000_000_000;
  return new ActivityInboxStore({
    isViewing: () => options?.viewing === true,
    sessionSummary: (_scope, session_id) => {
      if (session_id === "s-controller") {
        return { session_id, title: "Alex", role: "controller" } as never;
      }
      if (session_id === "s-proxy") {
        return {
          session_id,
          title: "Alex work",
          role: "standard",
          proxy: { controller_session_id: "s-controller", changed_at_ms: 1 },
        } as never;
      }
      if (session_id === "s-uncached-assistant") {
        return undefined;
      }
      return { session_id, title: `会话 ${session_id}`, role: "standard" } as never;
    },
    isHiddenSession: (session_id) => session_id.startsWith("scheduled_session_") || session_id === "s-side-chat",
    assistantName: (id) => (id === "a1" ? "销售助理小莫" : undefined),
    assistantMuted: () => false,
    groupName: (id) => (id === "g1" ? "新品发布群" : undefined),
    now: () => {
      time += 1000;
      return time;
    },
  });
}

describe("ActivityInboxStore & ActivityNotificationBell & Moki fiery sprint", () => {
  it("tracks collaboration completions, approvals, assistant messages, sprint recall and re-trigger", async () => {
    const inbox = createInbox({ viewing: false });
    expect(inbox.has_unread).toBe(false);
    expect(inbox.should_sprint).toBe(false);

    // 1. 协作模式后台任务完成
    inbox.ingestEvent(
      "local",
      {
        sequence: 1,
        emitted_at_ms: 100,
        event: {
          type: "run_finished",
          session_id: "s-bg",
          run_id: "r1",
          status: "completed",
        } as never,
      },
      null,
      true,
    );

    expect(inbox.unread_count).toBe(1);
    expect(inbox.should_sprint).toBe(true);
    expect(inbox.sorted_items[0]?.mode).toBe("collaboration");
    expect(inbox.sorted_items[0]?.title).toBe("会话 s-bg");

    // 2. 点击 Moki 手动召回休息：火焰奔跑停止，但未读角标仍保持高亮
    inbox.recallSprint();
    expect(inbox.should_sprint).toBe(false);
    expect(inbox.has_unread).toBe(true);

    // 3. 助理模式收到新消息：自动重新唤醒火焰奔跑
    const mockClient = {
      command: vi.fn(async (cmd: { type: string }) => {
        if (cmd.type === "get_assistant_chat") {
          return {
            payload: {
              messages: [
                {
                  message_id: "m1",
                  sequence: 7,
                  sender: "assistant",
                  parts: [{ type: "text", text: "报价单已整理完成，请查收！" }],
                  reply_to_message_id: null,
                  created_at_ms: 200,
                  owner_status: null,
                },
              ],
            },
          };
        }
        return { payload: {} };
      }),
    };

    inbox.ingestEvent(
      "local",
      {
        sequence: 2,
        emitted_at_ms: 200,
        event: {
          type: "assistant_chat_changed",
          assistant_id: "a1",
          sequence: 7,
        } as never,
      },
      mockClient as never,
      true,
    );

    await vi.waitFor(() => {
      expect(inbox.unread_count).toBe(2);
    });
    expect(inbox.should_sprint).toBe(true);
    expect(inbox.sorted_items[0]?.mode).toBe("assistant");
    expect(inbox.sorted_items[0]?.title).toBe("销售助理小莫");
    expect(inbox.sorted_items[0]?.summary).toContain("报价单已整理完成");

    // 4. 全部标记已读后：未读归零、停止奔跑
    inbox.markAllRead();
    expect(inbox.unread_count).toBe(0);
    expect(inbox.should_sprint).toBe(false);
    inbox.dispose();
  });

  it("suppresses notifications when the user is already viewing the target destination", () => {
    const inbox = createInbox({ viewing: true });
    inbox.ingestEvent(
      "local",
      {
        sequence: 1,
        emitted_at_ms: 100,
        event: {
          type: "run_finished",
          session_id: "s-current",
          run_id: "r1",
          status: "completed",
        } as never,
      },
      null,
      true,
    );
    expect(inbox.items.length).toBe(0);
    expect(inbox.should_sprint).toBe(false);
    inbox.dispose();
  });

  it("never classifies assistant controller/proxy, hidden, or uncataloged assistant sessions as collaboration alerts", async () => {
    const inbox = createInbox({ viewing: false });
    const mockClient = {
      command: vi.fn(async (cmd: { type: string; payload?: { session_id?: string } }) => {
        if (cmd.type === "get_session") {
          return {
            payload: {
              session: {
                session_id: cmd.payload?.session_id,
                title: "Alex",
                role: cmd.payload?.session_id === "s-uncached-assistant" ? "standard" : "controller",
              },
            },
          };
        }
        if (cmd.type === "list_sessions") {
          // 协作目录不包含助理所属会话
          return { payload: { sessions: [], has_more: false } };
        }
        return { payload: {} };
      }),
    };

    for (const session_id of [
      "s-controller",
      "s-proxy",
      "scheduled_session_123",
      "s-side-chat",
      "s-uncached-assistant",
    ]) {
      inbox.ingestEvent(
        "local",
        {
          sequence: 1,
          emitted_at_ms: 100,
          event: {
            type: "run_finished",
            session_id,
            run_id: `r-${session_id}`,
            status: "completed",
          } as never,
        },
        mockClient as never,
        true,
      );
    }

    await vi.waitFor(() => {
      expect(mockClient.command).toHaveBeenCalledWith(
        expect.objectContaining({ type: "list_sessions" }),
      );
    });
    expect(inbox.items.length).toBe(0);
    expect(inbox.should_sprint).toBe(false);
    inbox.dispose();
  });

  it("never triggers false alerts on silent subscription typing turns or silent publish_message, and supports proactive agent_notification notify/quiet/dismiss", async () => {
    const inbox = createInbox({ viewing: false });
    const mockClient = {
      command: vi.fn(async () => ({
        payload: {
          messages: [
            {
              message_id: "m-silent",
              sequence: 2,
              sender: "assistant",
              parts: [{ type: "text", text: "NO_REPLY" }],
              reply_to_message_id: null,
              created_at_ms: 200,
              owner_status: null,
            },
          ],
        },
      })),
    };

    // 1. 订阅时间到期 -> 主控静默轮询（typing true -> false，无新消息）绝不触发通知
    inbox.ingestEvent(
      "local",
      { sequence: 1, emitted_at_ms: 100, event: { type: "assistant_typing", assistant_id: "a1", typing: true } as never },
      mockClient as never,
      true,
    );
    inbox.ingestEvent(
      "local",
      { sequence: 2, emitted_at_ms: 150, event: { type: "assistant_typing", assistant_id: "a1", typing: false } as never },
      mockClient as never,
      true,
    );
    expect(inbox.items.length).toBe(0);
    expect(inbox.should_sprint).toBe(false);

    // 2. publish_message(silent: true) 不触发通知
    inbox.ingestEvent(
      "local",
      {
        sequence: 3,
        emitted_at_ms: 160,
        event: { type: "assistant_chat_changed", assistant_id: "a1", sequence: 2, silent: true } as never,
      },
      mockClient as never,
      true,
    );
    expect(inbox.items.length).toBe(0);
    expect(mockClient.command).not.toHaveBeenCalled();

    // 3. Agent 主动调用 notify_user(level="quiet", tag="sub:gh") -> 静默写入列表，但不触发 Moki 奔跑
    inbox.ingestEvent(
      "local",
      {
        sequence: 4,
        emitted_at_ms: 200,
        event: {
          type: "agent_notification",
          action: "notify",
          mode: "assistant",
          assistant_id: "a1",
          summary: "本轮巡检过滤了 12 封旧邮件，暂无异常",
          level: "quiet",
          dedup_key: "agent:assistant:a1:sub:gh",
        } as never,
      },
      mockClient as never,
      true,
    );
    expect(inbox.unread_count).toBe(1);
    expect(inbox.should_sprint).toBe(false);
    expect(inbox.sorted_items[0]?.category).toBe("agent_notice");
    expect(inbox.sorted_items[0]?.title).toBe("销售助理小莫");

    // 4. 同一 tag 升级为 normal -> 原地更新并唤醒 Moki 奔跑
    inbox.ingestEvent(
      "local",
      {
        sequence: 5,
        emitted_at_ms: 300,
        event: {
          type: "agent_notification",
          action: "notify",
          mode: "assistant",
          assistant_id: "a1",
          summary: "收到 1 封新的 GitHub PR Review 邮件：#142",
          level: "normal",
          dedup_key: "agent:assistant:a1:sub:gh",
        } as never,
      },
      mockClient as never,
      true,
    );
    expect(inbox.items.length).toBe(1);
    expect(inbox.should_sprint).toBe(true);
    expect(inbox.sorted_items[0]?.summary).toContain("#142");

    // 5. Agent 主动调用 notify_user(action="dismiss", tag="sub:gh") -> 精准撤回通知并停止奔跑
    inbox.ingestEvent(
      "local",
      {
        sequence: 6,
        emitted_at_ms: 400,
        event: {
          type: "agent_notification",
          action: "dismiss",
          mode: "assistant",
          assistant_id: "a1",
          level: "normal",
          dedup_key: "agent:assistant:a1:sub:gh",
        } as never,
      },
      mockClient as never,
      true,
    );
    expect(inbox.items.length).toBe(0);
    expect(inbox.should_sprint).toBe(false);
    inbox.dispose();
  });

  it("activates bell in theme color, opens hover popover list, and navigates on click", () => {
    const inbox = createInbox({ viewing: false });
    inbox.push({
      dedup_key: "assistant:a1",
      mode: "assistant",
      category: "assistant_message",
      title: "销售助理小莫",
      summary: "客户已确认样品报价",
      destination: { type: "assistant", assistant_id: "a1" },
    });
    inbox.push({
      dedup_key: "collab:local:s1:turn",
      mode: "collaboration",
      category: "turn_completed",
      title: "STEP零件图纸解析",
      summary: "3D 场景已生成完毕",
      destination: {
        type: "collaboration_session",
        scope: "local",
        target: {
          kind: "turn",
          scope: "local",
          owner: { type: "main_session", session_id: "s1" },
          run_id: "r1",
        },
      },
    });

    const openActivityNotification = vi.fn(async (id: string) => {
      inbox.markRead(id);
      return true;
    });

    const fakeRoot = {
      activity_inbox: inbox,
      openActivityNotification,
    } as unknown as RootStore;

    render(
      <RootStoreProvider store={fakeRoot}>
        <ActivityNotificationBell />
      </RootStoreProvider>,
    );

    const trigger = screen.getByRole("button", { name: "通知中心（有未读通知）" });
    expect(trigger.getAttribute("data-active")).toBe("true");
    // Ghost 风格不再在按钮上显示数字角标
    expect(trigger.textContent?.trim() ?? "").toBe("");

    // 鼠标悬浮展开轻量 Ghost 通知列表
    fireEvent.mouseEnter(trigger);
    const dialog = screen.getByRole("dialog", { name: "通知中心列表" });
    expect(dialog).toBeTruthy();
    expect(dialog.textContent).not.toContain("2 条未读");
    expect(screen.getByText("销售助理小莫")).toBeTruthy();
    expect(screen.getByText("STEP零件图纸解析")).toBeTruthy();
    expect(screen.getByText("助理模式")).toBeTruthy();
    expect(screen.getByText("协作模式")).toBeTruthy();

    // 点击助理通知触发跨模式跳转并标记已读
    fireEvent.click(screen.getByText("销售助理小莫"));
    expect(openActivityNotification).toHaveBeenCalledTimes(1);
    expect(inbox.unread_count).toBe(1);
    inbox.dispose();
  });

  it("detaches Moki wordmark into fiery sprint on sprintAlert and recalls cleanly on click", async () => {
    const onRecall = vi.fn();

    function Harness() {
      const { sprinting, recallSprint } = useMokiWander();
      return (
        <aside data-shell-sidebar="left">
          <div data-moki-brand-row="true">
            <button
              data-moki-wordmark-home="true"
              data-sprinting={sprinting ? "true" : "false"}
              onClick={recallSprint}
              type="button"
            >
              <svg width="80" height="36" />
            </button>
            <span data-moki-mode-picker="true">模式</span>
          </div>
        </aside>
      );
    }

    const rectMock = vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (this: Element) {
      if (this.getAttribute("data-shell-sidebar") === "left") {
        return { left: 0, top: 0, right: 260, bottom: 900, width: 260, height: 900, x: 0, y: 0, toJSON: () => ({}) } as DOMRect;
      }
      if (this.getAttribute("data-moki-mode-picker") === "true") {
        return { left: 170, top: 48, right: 230, bottom: 76, width: 60, height: 28, x: 170, y: 48, toJSON: () => ({}) } as DOMRect;
      }
      return { left: 14, top: 48, right: 94, bottom: 84, width: 80, height: 36, x: 14, y: 48, toJSON: () => ({}) } as DOMRect;
    });

    const { container, rerender } = render(
      <MokiWanderProvider canSprint canWander onRecallSprint={onRecall} sprintAlert>
        <Harness />
      </MokiWanderProvider>,
    );

    const runway = getSprintRunway(container.querySelector('[data-moki-wordmark-home="true"]')!);
    expect(runway).toBeTruthy();
    expect(runway!.leftX).toBe(20);
    expect(runway!.rightX).toBe(238);

    await vi.waitFor(() => {
      expect(container.querySelector('[data-moki-sprint="active"]')).toBeTruthy();
    });

    // 点击空槽位/召回按钮触发 onRecallSprint
    act(() => {
      fireEvent.click(container.querySelector('[data-moki-wordmark-home="true"]')!);
    });
    expect(onRecall).toHaveBeenCalledTimes(1);

    // 上层关闭 sprintAlert 后安全回位
    rerender(
      <MokiWanderProvider canSprint canWander onRecallSprint={onRecall} sprintAlert={false}>
        <Harness />
      </MokiWanderProvider>,
    );

    rectMock.mockRestore();
  });
});
