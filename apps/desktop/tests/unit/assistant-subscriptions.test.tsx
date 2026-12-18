import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { observable, runInAction } from "mobx";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { AssistantConfirmationSnapshot, SubscriptionSnapshot } from "@ez-assistant/protocol";
import { SubscriptionList } from "../../src/features/assistants/AssistantInfoPanel/SubscriptionsSection";
import { ConfirmationsBar } from "../../src/features/assistants/ConfirmationsBar";
import type { RootStore } from "../../src/stores/RootStore";
import { RootStoreProvider } from "../../src/stores/RootStoreContext";

afterEach(cleanup);

type Request = { type: string; payload: Record<string, unknown> };

const stock: SubscriptionSnapshot = {
  subscription_id: "sub-1",
  assistant_id: "assistant-1",
  contact_id: "contact-1",
  name: "库存告警",
  instructions: "低于十件就说",
  interval_minutes: 5,
  status: "enabled",
  endpoint: "http://127.0.0.1:7240/subscriptions/personal/sub-1/events",
  pending_count: 2,
  created_at_ms: 1,
};

let items: SubscriptionSnapshot[];
let failure: string | null;
let sent: Request[];
let assistants: {
  client: unknown;
  subscription_revisions: Record<string, number>;
  channel_revisions: Record<string, number>;
  contact_revisions: Record<string, number>;
};

beforeEach(() => {
  items = [stock];
  failure = null;
  sent = [];
  const command = vi.fn(async (request: Request) => {
    if (request.type === "list_subscriptions") {
      expect(request.payload).toEqual({ assistant_id: "assistant-1", contact_id: "contact-1" });
      return { type: request.type, payload: { subscriptions: items } };
    }
    sent.push(request);
    if (failure) throw new Error(failure);
    return { type: request.type, payload: { subscription: stock, token: "ezs_secret" } };
  });
  assistants = observable({
    client: { command },
    subscription_revisions: {},
    channel_revisions: {},
    contact_revisions: {},
  });
  render(
    <RootStoreProvider store={{ assistants } as unknown as RootStore}>
      <SubscriptionList assistant_id="assistant-1" contact_id="contact-1" empty="暂无" />
    </RootStoreProvider>,
  );
});

async function choose(action: string) {
  fireEvent.click(await screen.findByRole("button", { name: "更多操作 库存告警" }));
  fireEvent.click(await screen.findByRole("menuitem", { name: action }));
}

it("creates a subscription for the current contact and shows the token only once", async () => {
  fireEvent.click(await screen.findByRole("button", { name: "新建订阅" }));
  const form = await screen.findByRole("dialog", { name: "新建订阅" });
  const create = within(form).getByRole("button", { name: "创建" });
  expect(create).toBeDisabled();
  fireEvent.change(within(form).getByLabelText("名称"), { target: { value: " 库存告警 " } });

  // 失败时保留已填内容，可以直接重试。
  failure = "这位联系人的订阅已达 5 个";
  fireEvent.click(create);
  expect(await within(form).findByRole("alert")).toHaveTextContent("已达 5 个");
  failure = null;
  fireEvent.click(within(form).getByRole("button", { name: "创建" }));

  const credentials = await screen.findByRole("dialog", { name: "推送地址与令牌" });
  expect(sent.at(-1)).toEqual({
    type: "create_subscription",
    payload: {
      assistant_id: "assistant-1",
      contact_id: "contact-1",
      name: "库存告警",
      instructions: undefined,
      interval_minutes: 5,
    },
  });
  expect(within(credentials).getByLabelText("令牌")).toHaveTextContent("ezs_secret");
  expect(within(credentials).getByLabelText("示例命令")).toHaveTextContent(
    `curl -X POST '${stock.endpoint}' \\ -H 'Authorization: Bearer ezs_secret'`,
  );
  fireEvent.keyDown(document, { key: "Escape" });
  expect(screen.getByRole("dialog", { name: "推送地址与令牌" })).toBeInTheDocument();
  fireEvent.click(within(credentials).getByRole("button", { name: "已保存，关闭" }));
  await waitFor(() => expect(document.body.textContent).not.toContain("ezs_secret"));
});

it("shows the state of each subscription and follows subscription events", async () => {
  expect(await screen.findByText("最短间隔 5 分钟 · 2 个待送达")).toBeInTheDocument();
  expect(screen.getByText("还没有收到事件")).toBeInTheDocument();
  items = [{ ...stock, status: "reception_unavailable", last_event_at_ms: 1, pending_count: 0 }];
  runInAction(() => {
    assistants.subscription_revisions = { "assistant-1": 1 };
  });
  expect(await screen.findByText("接待不可用，暂不接收事件。")).toBeInTheDocument();
  expect(screen.getByText(/^最近收到/)).toBeInTheDocument();
});

it("edits, pauses, resets the token of and deletes a subscription", async () => {
  await choose("编辑");
  const form = await screen.findByRole("dialog", { name: "编辑订阅" });
  fireEvent.change(within(form).getByLabelText("处理说明"), { target: { value: "低于五件才说" } });
  fireEvent.click(within(form).getByRole("button", { name: "保存" }));
  await waitFor(() =>
    expect(sent.at(-1)).toEqual({
      type: "update_subscription",
      payload: {
        subscription_id: "sub-1",
        name: "库存告警",
        instructions: "低于五件才说",
        interval_minutes: 5,
      },
    }),
  );
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  items = [{ ...stock, status: "paused" }];
  await choose("暂停");
  expect(await screen.findByText("已暂停")).toBeInTheDocument();
  expect(sent.at(-1)?.payload).toEqual({ subscription_id: "sub-1", enabled: false });
  await choose("恢复");
  await waitFor(() => expect(sent.at(-1)?.payload).toEqual({ subscription_id: "sub-1", enabled: true }));

  await choose("重置令牌");
  const reset = await screen.findByRole("dialog", { name: "重置令牌" });
  fireEvent.click(within(reset).getByRole("button", { name: "重置" }));
  const credentials = await screen.findByRole("dialog", { name: "推送地址与令牌" });
  expect(sent.at(-1)).toEqual({ type: "reset_subscription_token", payload: { subscription_id: "sub-1" } });
  fireEvent.click(within(credentials).getByRole("button", { name: "已保存，关闭" }));

  await choose("删除");
  const remove = await screen.findByRole("dialog", { name: "删除订阅" });
  expect(remove).toHaveTextContent("脚本不会自动停止");
  items = [];
  fireEvent.click(within(remove).getByRole("button", { name: "删除" }));
  expect(await screen.findByText("暂无")).toBeInTheDocument();
  expect(sent.at(-1)).toEqual({ type: "delete_subscription", payload: { subscription_id: "sub-1" } });
});

it("confirms subscription changes by their instructions and events as a whole", async () => {
  cleanup();
  const base = {
    assistant_id: "assistant-1",
    purpose: "subscription",
    contact_id: "contact-1",
    contact_name: "张三",
    platform: "dingtalk",
    files: [],
    created_at_ms: 1,
    expires_at_ms: 2,
  } satisfies Partial<AssistantConfirmationSnapshot>;
  const confirmations: AssistantConfirmationSnapshot[] = [
    {
      ...base,
      confirmation_id: "c-change",
      kind: "delegation",
      message: "新建订阅\n名称：库存告警\n最短送达间隔：5 分钟\n处理说明：\n低于十件就说",
    },
    { ...base, confirmation_id: "c-events", kind: "delivery", message: "货架 A 剩 3 件" },
  ];
  const resolved: unknown[] = [];
  const command = vi.fn(async (request: Request) => {
    if (request.type === "list_assistant_confirmations") {
      return { type: request.type, payload: { confirmations } };
    }
    resolved.push(request.payload);
    return { type: request.type, payload: { outcome: "resolved" } };
  });
  render(
    <RootStoreProvider
      store={{ assistants: observable({ client: { command }, confirmation_revisions: {} }) } as unknown as RootStore}
    >
      <ConfirmationsBar assistant_id="assistant-1" />
    </RootStoreProvider>,
  );
  const toggle = await screen.findByRole("button", { name: /待确认/ });
  expect(toggle).toHaveTextContent("张三的订阅等 2 项");
  fireEvent.click(toggle);

  const change = (await screen.findByText(/名称：库存告警/)).closest("article") as HTMLElement;
  expect(within(change).getByText("订阅")).toBeInTheDocument();
  fireEvent.click(within(change).getByRole("button", { name: "修改" }));
  const area = within(change).getByLabelText("修改处理说明");
  expect(area).toHaveValue("低于十件就说");
  // 处理说明可选，允许清空。
  fireEvent.change(area, { target: { value: "" } });
  fireEvent.click(within(change).getByRole("button", { name: "修改后同意" }));
  await waitFor(() =>
    expect(resolved.at(-1)).toEqual({ confirmation_id: "c-change", action: { type: "send", text: "" } }),
  );

  const events = screen.getByText("货架 A 剩 3 件").closest("article") as HTMLElement;
  await waitFor(() => expect(within(events).getByRole("button", { name: "发送" })).toBeEnabled());
  fireEvent.click(within(events).getByRole("button", { name: "发送" }));
  await waitFor(() => expect(resolved.at(-1)).toEqual({ confirmation_id: "c-events", action: { type: "send" } }));
});

it("accepts a custom delivery interval within the allowed range", async () => {
  items = [{ ...stock, interval_minutes: 30 }];
  runInAction(() => {
    assistants.subscription_revisions = { "assistant-1": 1 };
  });
  await screen.findByText(/最短间隔 30 分钟/);
  await choose("编辑");
  const form = await screen.findByRole("dialog", { name: "编辑订阅" });
  const custom = within(form).getByLabelText("自定义间隔（分钟）");
  expect(custom).toHaveValue(30);
  for (const value of ["", "0", "1.5", "1441"]) {
    fireEvent.change(custom, { target: { value } });
    expect(within(form).getByRole("button", { name: "保存" })).toBeDisabled();
  }
  fireEvent.change(custom, { target: { value: "90" } });
  fireEvent.click(within(form).getByRole("button", { name: "保存" }));
  await waitFor(() => expect(sent.at(-1)?.payload).toMatchObject({ interval_minutes: 90 }));
});
