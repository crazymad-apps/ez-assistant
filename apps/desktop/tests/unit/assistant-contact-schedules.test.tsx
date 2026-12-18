import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { observable } from "mobx";
import { afterEach, expect, it, vi } from "vitest";
import type {
  AssistantConfirmationSnapshot,
  AssistantContactSnapshot,
  AssistantListItem,
  ScheduleSnapshot,
} from "@ez-assistant/protocol";
import { ContactChatView } from "../../src/features/assistants/AssistantInfoPanel/ContactsSection";
import { ConfirmationsBar } from "../../src/features/assistants/ConfirmationsBar";
import type { RootStore } from "../../src/stores/RootStore";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";

afterEach(cleanup);

const item = { assistant_id: "assistant-1", name: "采购" } as AssistantListItem;
const zhang: AssistantContactSnapshot = {
  contact_id: "contact-1",
  channel_id: "channel-1",
  platform: "dingtalk",
  display_name: "张三",
  last_message_at_ms: 1,
};
const owner = { kind: "contact", assistant_id: "assistant-1", contact_id: "contact-1" } as const;

function plan(enabled: boolean): ScheduleSnapshot {
  return {
    schedule_id: "schedule-1",
    owner,
    settings: {
      name: "库存报表",
      enabled,
      rule: { type: "daily", time: "09:00" },
    } as ScheduleSnapshot["settings"],
    next_run_at: enabled ? "2099-01-01 09:00" : null,
    once_triggered: false,
    deleting: false,
    blocked_reason: "reception_unavailable",
  } as ScheduleSnapshot;
}

it("lists a contact's scheduled tasks in the contact detail and pauses one", async () => {
  let enabled = true;
  const command = vi.fn(async (request: { type: string; payload: Record<string, unknown> }) => {
    const payload = (() => {
      switch (request.type) {
        case "get_assistant_chat":
          return { messages: [], next_cursor: null, typing: false };
        case "list_schedules":
          return { schedules: [plan(enabled)] };
        case "list_schedule_executions":
          return { executions: [] };
        case "set_schedule_enabled":
          enabled = request.payload.enabled as boolean;
          return {};
        default:
          throw new Error("unexpected " + request.type);
      }
    })();
    return { type: request.type, payload };
  });
  const assistants = observable({ client: { command }, contact_revisions: {} as Record<string, number> });
  render(
    <RootStoreProvider store={{ assistants } as unknown as RootStore}>
      <ContactChatView item={item} contact={zhang} back={() => {}} />
    </RootStoreProvider>,
  );
  fireEvent.click(screen.getByRole("tab", { name: "定时任务" }));
  expect(await screen.findByText("库存报表")).toBeInTheDocument();
  expect(command).toHaveBeenCalledWith({
    type: "list_schedules",
    payload: { owner, page: { offset: 0, limit: 50 } },
  });
  expect(screen.getByText("接待不可用，暂不执行。")).toBeInTheDocument();
  expect(screen.getByText(/修改内容需这位联系人重新提出/)).toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "更多操作 库存报表" }));
  fireEvent.click(await screen.findByRole("menuitem", { name: "暂停任务" }));
  await waitFor(() =>
    expect(command).toHaveBeenCalledWith({
      type: "set_schedule_enabled",
      payload: { schedule_id: "schedule-1", enabled: false },
    }),
  );
  expect(await screen.findByText("已暂停")).toBeInTheDocument();
  expect(document.body.textContent).not.toContain("主控");
});

it("approves a scheduled-task confirmation as is, after editing the instructions, or rejects it", async () => {
  const message = "张三想新建定时任务\n名称：库存报表\n时间：每天 09:00\n每次要做的事：\n汇总库存发给我";
  const snapshot: AssistantConfirmationSnapshot = {
    confirmation_id: "c-schedule",
    assistant_id: "assistant-1",
    kind: "delegation",
    purpose: "schedule",
    contact_id: "contact-1",
    contact_name: "张三",
    platform: "dingtalk",
    message,
    files: [],
    created_at_ms: 1,
    expires_at_ms: 2,
  };
  const resolved: unknown[] = [];
  const command = vi.fn(async (request: { type: string; payload: Record<string, unknown> }) => {
    if (request.type === "list_assistant_confirmations") {
      return { type: request.type, payload: { confirmations: [snapshot] } };
    }
    resolved.push(request.payload.action);
    return { type: request.type, payload: { outcome: "resolved" } };
  });
  const assistants = observable({ client: { command }, confirmation_revisions: {} as Record<string, number> });
  render(
    <RootStoreProvider store={{ assistants, local_files: { download: vi.fn() } } as unknown as RootStore}>
      <ConfirmationsBar assistant_id="assistant-1" />
    </RootStoreProvider>,
  );
  const toggle = await screen.findByRole("button", { name: /待确认/ });
  expect(toggle).toHaveTextContent("张三的定时任务");
  fireEvent.click(toggle);
  const card = (await screen.findByText(/名称：库存报表/)).closest("article") as HTMLElement;
  expect(card.querySelector("header span")?.textContent).toBe("定时任务");
  // 定时任务的确认不提供给助理的补充说明。
  expect(within(card).queryByLabelText("补充说明")).not.toBeInTheDocument();

  fireEvent.click(within(card).getByRole("button", { name: "同意" }));
  await waitFor(() => expect(resolved).toEqual([{ type: "approve" }]));

  fireEvent.click(within(card).getByRole("button", { name: "修改" }));
  const area = within(card).getByLabelText("修改每次要做的事");
  expect(area).toHaveValue("汇总库存发给我");
  fireEvent.change(area, { target: { value: "  " } });
  expect(within(card).getByRole("button", { name: "修改后同意" })).toBeDisabled();
  fireEvent.change(area, { target: { value: "只汇总缺货商品" } });
  fireEvent.click(within(card).getByRole("button", { name: "修改后同意" }));
  await waitFor(() => expect(resolved.at(-1)).toEqual({ type: "send", text: "只汇总缺货商品" }));

  fireEvent.click(within(card).getByRole("button", { name: "拒绝" }));
  await waitFor(() => expect(resolved.at(-1)).toEqual({ type: "reject" }));
});
