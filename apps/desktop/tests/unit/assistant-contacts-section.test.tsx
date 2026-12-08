import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { observable, runInAction } from "mobx";
import { afterEach, expect, it, vi } from "vitest";
import type { AssistantChannelCommand, AssistantChannelReception, AssistantChatMessage, AssistantContactSnapshot, AssistantListItem } from "@ez-assistant/protocol";
import { ContactChatView, ContactsSection } from "../../src/features/assistants/AssistantInfoPanel/ContactsSection";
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

function message(sequence: number, sender: "contact" | "assistant", text: string): AssistantChatMessage {
  return {
    message_id: "im-" + sequence,
    sequence,
    sender,
    contact_id: "contact-1",
    parts: [{ type: "text", text }],
    reply_to_message_id: null,
    created_at_ms: 1,
    owner_status: null,
  };
}

function mount(handler: (command: { type: string; payload: Record<string, unknown> }) => unknown) {
  const command = vi.fn(async (request: { type: string; payload: Record<string, unknown> }) => ({
    type: request.type,
    payload: handler(request),
  }));
  const assistants = observable({ client: { command }, contact_revisions: {} as Record<string, number> });
  const store = { assistants } as unknown as RootStore;
  return { command, assistants, store };
}

function setViewportMetrics(el: HTMLElement, metrics: { scrollHeight: number; clientHeight: number }) {
  Object.defineProperty(el, "scrollHeight", { configurable: true, get: () => metrics.scrollHeight });
  Object.defineProperty(el, "clientHeight", { configurable: true, get: () => metrics.clientHeight });
}

it("stays hidden until someone was received, then lists contacts and opens one", async () => {
  let contacts: AssistantContactSnapshot[] = [];
  const { assistants, store } = mount(() => ({ contacts }));
  const open = vi.fn();
  render(<RootStoreProvider store={store}><ContactsSection item={item} open={open} /></RootStoreProvider>);
  await act(async () => {});
  expect(screen.queryByRole("region", { name: "联系人" })).not.toBeInTheDocument();
  contacts = [zhang];
  act(() => {
    runInAction(() => {
      assistants.contact_revisions["assistant-1"] = 1;
    });
  });
  fireEvent.click(await screen.findByRole("button", { name: /张三/ }));
  expect(open).toHaveBeenCalledWith(zhang);
});

it("shows the contact's record read-only, requests a 100-item page, and follows new messages at bottom", async () => {
  let messages = [message(1, "contact", "报价单在哪")];
  const { command, assistants, store } = mount(() => ({ messages, next_cursor: null, typing: false }));
  const { container } = render(
    <RootStoreProvider store={store}><ContactChatView item={item} contact={zhang} back={() => {}} /></RootStoreProvider>,
  );
  const scroller = container.querySelector('[class*="records_scroll"]') as HTMLDivElement;
  const metrics = { scrollHeight: 900, clientHeight: 300 };
  setViewportMetrics(scroller, metrics);

  expect(await screen.findByText("报价单在哪")).toBeInTheDocument();
  expect(command).toHaveBeenCalledWith(
    expect.objectContaining({
      type: "get_assistant_chat",
      payload: expect.objectContaining({ contact_id: "contact-1", limit: 100 }),
    }),
  );
  expect(scroller.scrollTop).toBe(900);
  expect(screen.queryByRole("textbox")).not.toBeInTheDocument();

  metrics.scrollHeight = 1200;
  messages = [message(2, "assistant", "在共享盘里"), ...messages];
  act(() => {
    runInAction(() => {
      assistants.contact_revisions["assistant-1"] = 1;
    });
  });
  expect(await screen.findByText("在共享盘里")).toBeInTheDocument();
  expect(scroller.scrollTop).toBe(1200);
  expect(screen.getByText("张三")).toBeInTheDocument();
  expect(screen.getByText("采购")).toBeInTheDocument();
  expect(screen.getAllByRole("listitem")).toHaveLength(2);
});

it("auto-scrolls to bottom on open, lazy-loads older pages on scroll up while keeping position, and retries on failure", async () => {
  let fail_older = true;
  let latest_page = [message(102, "assistant", "最新回复"), message(101, "contact", "最近提问")];
  const older_page = [message(100, "assistant", "更早回复"), message(99, "contact", "更早提问")];
  const metrics = { scrollHeight: 1000, clientHeight: 400 };

  const { command, assistants, store } = mount((request) => {
    const before = request.payload.before_sequence;
    if (before === 101) {
      if (fail_older) throw new Error("网络超时");
      metrics.scrollHeight = 1600;
      return { messages: older_page, next_cursor: null, typing: false };
    }
    return { messages: latest_page, next_cursor: 101, typing: false };
  });

  const { container } = render(
    <RootStoreProvider store={store}><ContactChatView item={item} contact={zhang} back={() => {}} /></RootStoreProvider>,
  );
  const scroller = container.querySelector('[class*="records_scroll"]') as HTMLDivElement;
  setViewportMetrics(scroller, metrics);

  expect(await screen.findByText("最新回复")).toBeInTheDocument();
  expect(scroller.scrollTop).toBe(1000);

  // 上滑到顶部附近：首次懒加载失败，保留现有记录并展示重试按钮。
  scroller.scrollTop = 60;
  fireEvent.scroll(scroller);
  expect(await screen.findByText(/更早记录加载失败：网络超时/)).toBeInTheDocument();
  expect(screen.getByText("最新回复")).toBeInTheDocument();

  // 点击重试成功后，旧消息插入顶部并按高度差保持当前阅读位置。
  fail_older = false;
  fireEvent.click(screen.getByRole("button", { name: "重试" }));
  expect(await screen.findByText("更早提问")).toBeInTheDocument();
  expect(command).toHaveBeenCalledWith({
    type: "get_assistant_chat",
    payload: { assistant_id: "assistant-1", contact_id: "contact-1", before_sequence: 101, limit: 100 },
  });
  expect(scroller.scrollTop).toBe(660);

  // 按 sequence 升序排列：更早消息在前、最新消息在后。
  const texts = screen.getAllByRole("listitem").map((node) => node.textContent ?? "");
  expect(texts[0]).toContain("更早提问");
  expect(texts[1]).toContain("更早回复");
  expect(texts[2]).toContain("最近提问");
  expect(texts[3]).toContain("最新回复");

  // 仍在浏览历史（未回到底部）时收到新消息：保留已加载旧分页且不强制拉回底部。
  latest_page = [message(103, "contact", "追问一句"), ...latest_page];
  metrics.scrollHeight = 1750;
  act(() => {
    runInAction(() => {
      assistants.contact_revisions["assistant-1"] = 1;
    });
  });
  expect(await screen.findByText("追问一句")).toBeInTheDocument();
  expect(screen.getByText("更早提问")).toBeInTheDocument();
  expect(scroller.scrollTop).toBe(660);

  // 滑回底部后收到新消息：重新自动跟随到底部。
  scroller.scrollTop = 1350;
  fireEvent.scroll(scroller);
  latest_page = [message(104, "assistant", "马上回复"), ...latest_page];
  metrics.scrollHeight = 1900;
  act(() => {
    runInAction(() => {
      assistants.contact_revisions["assistant-1"] = 2;
    });
  });
  expect(await screen.findByText("马上回复")).toBeInTheDocument();
  await waitFor(() => expect(scroller.scrollTop).toBe(1900));
});

it("lists groups apart from contacts, enables one from its menu and names each speaker", async () => {
  const reception: AssistantChannelReception = {
    enabled: false,
    mode: "delegate",
    confirm_delegation: true,
    confirm_delivery: true,
    permissions: { deny_shell: true, deny_file_access: true, mcp_allowlist: [], skill_allowlist: [], plugin_allowlist: [] },
  };
  const group: AssistantContactSnapshot = {
    ...zhang,
    contact_id: "group-1",
    display_name: "采购群",
    last_message_at_ms: null,
    group_reception: reception,
  };
  const only_in_group = { ...zhang, contact_id: "contact-2", display_name: "李四", last_message_at_ms: null };
  const messages = [
    { ...message(1, "contact", "报价多少"), speaker: { contact_id: "contact-2", display_name: "李四" } },
    message(2, "contact", "我也想知道"),
  ];
  const { store, assistants } = mount((request) =>
    request.type === "get_assistant_chat"
      ? { messages, next_cursor: null, typing: false }
      : { contacts: [zhang, group, only_in_group] },
  );
  const assistantChannelCommand = vi.fn(async (command: AssistantChannelCommand) => {
    if (command.type !== "update_group_reception") throw new Error("unexpected command");
    return {
      type: command.type,
      payload: { contacts: [{ ...group, group_reception: command.payload.reception }] },
    };
  });
  Object.assign(assistants.client, { assistantChannelCommand });
  const { unmount } = render(
    <RootStoreProvider store={store}><ContactsSection item={item} open={vi.fn()} /></RootStoreProvider>,
  );
  const groups = await screen.findByRole("region", { name: "群聊" });
  expect(groups).toHaveTextContent("采购群");
  expect(groups).toHaveTextContent("已停用");
  expect(screen.getByRole("region", { name: "联系人" })).not.toHaveTextContent(/采购群|李四/);

  fireEvent.click(screen.getByRole("button", { name: "更多操作 采购群" }));
  fireEvent.click(screen.getByRole("menuitem", { name: "启用" }));
  expect(await screen.findByText(/已启用/)).toBeInTheDocument();
  expect(assistantChannelCommand).toHaveBeenCalledWith({
    type: "update_group_reception",
    payload: { contact_id: "group-1", reception: { ...reception, enabled: true } },
  });
  unmount();

  render(
    <RootStoreProvider store={store}><ContactChatView item={item} contact={group} back={() => {}} /></RootStoreProvider>,
  );
  expect((await screen.findByText("报价多少")).closest("li")).toHaveTextContent("李四");
  expect(screen.getByText("我也想知道").closest("li")).toHaveTextContent("主人");
});
