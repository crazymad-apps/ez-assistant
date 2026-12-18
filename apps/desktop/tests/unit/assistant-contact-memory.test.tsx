import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { observable, runInAction } from "mobx";
import { afterEach, expect, it, vi } from "vitest";
import type {
  AssistantContactSnapshot,
  AssistantListItem,
  AssistantMemoryRequestSnapshot,
  PinnedMemoryCollectionSnapshot,
  PinnedMemorySnapshot,
} from "@ez-assistant/protocol";
import { ContactChatView } from "../../src/features/assistants/AssistantInfoPanel/ContactsSection";
import { MemoryRequestsSection } from "../../src/features/assistants/AssistantInfoPanel/MemoryRequestsSection";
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
const capabilities = {
  max_persona_bytes: 1,
  max_pinned_entries: 64,
  max_pinned_category_bytes: 1,
  max_pinned_content_bytes: 1,
  max_attributes_per_entry: 1,
  max_attribute_key_bytes: 1,
  max_attribute_string_bytes: 1,
};

function memory(id: string, content: string, revision = 1): PinnedMemorySnapshot {
  return {
    id,
    category: "偏好",
    content,
    attributes: {},
    created_by: { type: "user" },
    created_at_ms: 1,
    updated_at_ms: 1,
    revision,
  };
}

function collection(items: PinnedMemorySnapshot[], revision = 1): PinnedMemoryCollectionSnapshot {
  return { revision, items, capabilities };
}

function mount(handler: (command: { type: string; payload: Record<string, unknown> }) => unknown) {
  const command = vi.fn(async (request: { type: string; payload: Record<string, unknown> }) => ({
    type: request.type,
    payload: handler(request),
  }));
  const assistants = observable({
    client: { command },
    contact_revisions: {} as Record<string, number>,
    memory_request_revisions: {} as Record<string, number>,
  });
  return { command, assistants, store: { assistants } as unknown as RootStore };
}

it("switches the contact detail to its own memory and clears it after confirmation", async () => {
  let items = [memory("pm-1", "只用微信联系")];
  const { command, store } = mount((request) => {
    if (request.type === "get_assistant_chat") return { messages: [], next_cursor: null, typing: false };
    if (request.type === "list_pinned_memories") return { collection: collection(items) };
    if (request.type === "clear_contact_memories") {
      items = [];
      return { collection: collection([], 2) };
    }
    throw new Error("unexpected " + request.type);
  });
  render(<RootStoreProvider store={store}><ContactChatView item={item} contact={zhang} back={() => {}} /></RootStoreProvider>);
  fireEvent.click(screen.getByRole("tab", { name: "分身记忆" }));
  expect(await screen.findByText("只用微信联系")).toBeInTheDocument();
  expect(command).toHaveBeenCalledWith({
    type: "list_pinned_memories",
    payload: { assistant_id: "assistant-1", contact_id: "contact-1" },
  });
  expect(screen.queryByText("只读")).not.toBeInTheDocument();

  fireEvent.click(screen.getByRole("button", { name: "全部清空" }));
  const dialog = await screen.findByRole("dialog");
  fireEvent.click(within(dialog).getByRole("button", { name: "全部清空" }));
  await waitFor(() => expect(screen.queryByText("只用微信联系")).not.toBeInTheDocument());
  expect(command).toHaveBeenCalledWith({
    type: "clear_contact_memories",
    payload: { assistant_id: "assistant-1", contact_id: "contact-1" },
  });

  fireEvent.click(screen.getByRole("tab", { name: "接待记录" }));
  expect(screen.getByText("只读")).toBeInTheDocument();
});

function memoryRequest(patch: Partial<AssistantMemoryRequestSnapshot>): AssistantMemoryRequestSnapshot {
  return {
    request_id: "r-1",
    contact_id: "contact-1",
    contact_name: "张三",
    source_session_id: "s-1",
    action: "create",
    proposed_category: "流程",
    proposed_content: "发票寄财务",
    reason: "同事常问",
    created_at_ms: 1,
    ...patch,
  };
}

it("lists memory requests, blocks approving a changed target, and approves with edits", async () => {
  let requests: AssistantMemoryRequestSnapshot[] = [];
  const { command, assistants, store } = mount((request) => {
    if (request.type === "list_assistant_memory_requests") return { requests };
    if (request.type === "resolve_assistant_memory_request") {
      requests = requests.filter((entry) => entry.request_id !== request.payload.request_id);
      return { applied: true, requests, collection: collection([]) };
    }
    throw new Error("unexpected " + request.type);
  });
  render(<RootStoreProvider store={store}><MemoryRequestsSection item={item} /></RootStoreProvider>);
  await act(async () => {});
  expect(screen.queryByRole("region", { name: "记忆申请" })).not.toBeInTheDocument();

  requests = [
    memoryRequest({}),
    memoryRequest({
      request_id: "r-2",
      action: "update",
      target_memory_id: "pm-1",
      original_category: "地址",
      original_content: "3 号楼",
      original_revision: 1,
      current: memory("pm-1", "4 号楼", 2),
      proposed_category: "地址",
      proposed_content: "5 号楼",
    }),
  ];
  act(() => {
    runInAction(() => {
      assistants.memory_request_revisions["assistant-1"] = 1;
    });
  });
  const section = await screen.findByRole("region", { name: "记忆申请" });
  expect(within(section).getByLabelText("2 条待处理")).toBeInTheDocument();
  const changed = within(section).getByText("4 号楼").closest("li")!;
  expect(within(changed).getByText("原条目已变化 · 当前")).toBeInTheDocument();
  expect(within(changed).getByRole("button", { name: "批准" })).toBeDisabled();

  fireEvent.click(within(changed).getByRole("button", { name: "修改后批准" }));
  fireEvent.change(within(changed).getByLabelText("正文"), { target: { value: "6 号楼" } });
  fireEvent.click(within(changed).getByRole("button", { name: "保存并批准" }));
  await waitFor(() => expect(screen.queryByText("4 号楼")).not.toBeInTheDocument());
  expect(command).toHaveBeenCalledWith({
    type: "resolve_assistant_memory_request",
    payload: {
      assistant_id: "assistant-1",
      request_id: "r-2",
      decision: { type: "approve_edited", category: "地址", content: "6 号楼" },
    },
  });

  fireEvent.click(screen.getByRole("button", { name: "批准" }));
  await waitFor(() => expect(screen.queryByRole("region", { name: "记忆申请" })).not.toBeInTheDocument());
});

it("keeps a create request and explains when the assistant memory is full", async () => {
  const pending = [memoryRequest({})];
  const { store } = mount((request) => {
    if (request.type === "list_assistant_memory_requests") return { requests: pending };
    return { applied: false, requests: pending, collection: collection([]) };
  });
  render(<RootStoreProvider store={store}><MemoryRequestsSection item={item} /></RootStoreProvider>);
  fireEvent.click(await screen.findByRole("button", { name: "批准" }));
  expect(await screen.findByText(/助理记忆已满/)).toBeInTheDocument();
  expect(screen.getByText("发票寄财务")).toBeInTheDocument();
});
