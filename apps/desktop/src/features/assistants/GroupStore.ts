import { makeAutoObservable, observableShallow, runInAction } from 'mobx';
import type {
  AssistantChatFile,
  AssistantChatInputPart,
  AssistantGroupMessage,
  AssistantGroupSnapshot,
  RuntimeEvent,
  SendAssistantGroupMessageRequest,
} from '@ez-assistant/protocol';
import type { RuntimeClient } from '../../runtime-client/RuntimeClient';
import { randomUuid } from '../../platform/randomUuid';
import { AssistantChat, failureMessage, type DraftFile, type PendingMessage } from './AssistantStore';

export type GroupChat = AssistantChat<AssistantGroupMessage, SendAssistantGroupMessageRequest>;
type GroupPending = PendingMessage<SendAssistantGroupMessageRequest>;

function failureCode(error: unknown) {
  return error instanceof Error && 'code' in error ? error.code : undefined;
}

/**
 * 内置群的前端投影：群列表、各群聊天与输入草稿。群、成员与消息的权威状态在 Runtime，
 * 这里只按命令结果与 `assistant_groups_changed`／`assistant_group_chat_changed` 事件重读。
 * 选中哪个群由 `AssistantStore` 管理，与选中助理互斥。
 */
export class GroupStore {
  items: AssistantGroupSnapshot[] = [];
  chats = new Map<string, GroupChat>();
  /** 输入框里已选的 @ 成员，按群保存；发送后清空。 */
  mentions: Record<string, string[]> = {};
  /** 助理是否正在处理（来自 `assistant_typing`）；群里据此显示成员的处理状态。 */
  typing: Record<string, boolean> = {};
  loaded = false;
  error = '';
  #list_read = 0;
  #reads = new Map<string, number>();
  #older_reads = new Map<string, Promise<void>>();
  #transfers = new Map<string, AbortController>();

  constructor(private readonly current_client: () => RuntimeClient | null) {
    makeAutoObservable<GroupStore, 'current_client'>(
      this,
      { items: observableShallow, current_client: false },
      { autoBind: true },
    );
  }

  get client() {
    return this.current_client();
  }

  find(id: string | null) {
    return id ? this.items.find((group) => group.group_id === id) : undefined;
  }

  chat(id: string): GroupChat {
    let chat = this.chats.get(id);
    if (!chat) {
      chat = new AssistantChat<AssistantGroupMessage, SendAssistantGroupMessageRequest>();
      this.chats.set(id, chat);
    }
    return chat;
  }

  /** 换连接时中止上传并把未确认的消息标为待重试；新连接上重读并重发。 */
  connect(client: RuntimeClient | null, changed: boolean) {
    if (changed) {
      for (const transfer of this.#transfers.values()) transfer.abort();
      this.#transfers.clear();
      for (const chat of this.chats.values()) {
        chat.files = chat.files.map((file) => (file.result || file.error ? file : { ...file, error: '上传连接已中断' }));
        chat.pending = chat.pending.map((message) => ({ ...message, error: message.error ?? '发送结果尚未确认' }));
      }
      this.typing = {};
    }
    if (!client) return;
    void this.list();
    for (const [id, chat] of this.chats) {
      void this.refresh(id);
      for (const pending of chat.pending.filter((p) => p.error)) void this.retry(id, pending);
    }
  }

  dispose() {
    for (const transfer of this.#transfers.values()) transfer.abort();
    this.#transfers.clear();
    this.chats.clear();
    this.items = [];
    this.mentions = {};
    this.typing = {};
    this.loaded = false;
    this.#reads.clear();
    this.#older_reads.clear();
  }

  async list() {
    const client = this.client;
    if (!client) return;
    const read = ++this.#list_read;
    try {
      const { payload } = await client.command({ type: 'list_assistant_groups', payload: {} });
      if (client !== this.client || read !== this.#list_read) return;
      runInAction(() => {
        this.items = payload.groups;
        this.error = '';
        this.loaded = true;
        // 已解散的群释放本地草稿与消息。
        for (const id of this.chats.keys()) if (!this.find(id)) this.forget(id);
      });
    } catch (error) {
      if (client === this.client && read === this.#list_read)
        runInAction(() => {
          this.error = failureMessage(error);
          this.loaded = true;
        });
    }
  }

  forget(id: string) {
    const chat = this.chats.get(id);
    for (const file of chat?.files ?? []) this.#transfers.get(file.key)?.abort();
    for (const p of chat?.pending ?? []) this.#transfers.get(p.request.idempotency_key)?.abort();
    this.chats.delete(id);
    delete this.mentions[id];
  }

  loadEarlier(id: string): Promise<void> {
    const active = this.#older_reads.get(id);
    if (active) return active;
    const read = this.refresh(id, true).finally(() => {
      if (this.#older_reads.get(id) === read) this.#older_reads.delete(id);
    });
    this.#older_reads.set(id, read);
    return read;
  }

  /** 与私聊相同：最新页补读到已加载的最后一条；`older` 从游标向前读一页。 */
  async refresh(id: string, older = false) {
    const client = this.client;
    if (!client) return;
    const chat = this.chat(id);
    if (older && (!chat.cursor || chat.older_loading)) return;
    const key = id + (older ? '/older' : '/latest');
    const read = (this.#reads.get(key) ?? 0) + 1;
    this.#reads.set(key, read);
    const current = () => client === this.client && this.chats.get(id) === chat && this.#reads.get(key) === read;
    if (older) chat.older_loading = true;
    try {
      const previous = chat.messages.at(-1)?.sequence;
      let cursor = older ? chat.cursor : null;
      const messages: AssistantGroupMessage[] = [];
      do {
        const { payload } = await client.command({
          type: 'get_assistant_group_chat',
          payload: { group_id: id, before_sequence: cursor, limit: 50 },
        });
        if (!current()) return;
        messages.push(...payload.messages);
        cursor = payload.next_cursor;
      } while (!older && previous !== undefined && cursor !== null && cursor > previous + 1);
      runInAction(() => {
        if (older || !chat.loaded) chat.cursor = cursor;
        chat.merge(messages);
        chat.loaded = true;
        chat.error = '';
      });
    } catch (error) {
      if (!current()) return;
      runInAction(() => { chat.error = failureMessage(error); });
      // 群可能已被解散：重读列表，解散的群随之释放。
      void this.list();
    } finally {
      if (older && this.chats.get(id) === chat) runInAction(() => { chat.older_loading = false; });
    }
  }

  observe(event: RuntimeEvent) {
    if (event.type === 'assistant_typing' && !event.contact_id) {
      this.typing[event.assistant_id] = event.typing;
    } else if (event.type === 'assistant_groups_changed' || event.type === 'assistant_deleted') {
      void this.list();
    } else if (event.type === 'assistant_group_chat_changed') {
      void this.list();
      if (this.chats.get(event.group_id)?.loaded) void this.refresh(event.group_id);
    }
  }

  setMentions(id: string, mentions: string[]) {
    this.mentions[id] = mentions;
  }

  async upload(id: string, file: File, key: string = randomUuid(), kind: DraftFile['kind'] = 'file', offset?: number) {
    const client = this.client;
    if (!client) return;
    const chat = this.chat(id);
    if (chat.files.some((item) => item.key === key)) {
      chat.files = chat.files.map((item) => (item.key === key ? { ...item, error: undefined, progress: 0 } : item));
    } else {
      const split = offset ?? chat.text.length;
      chat.files = [...chat.files, { key, file, kind, before: chat.text.slice(0, split) }];
      chat.text = chat.text.slice(split);
    }
    const controller = new AbortController();
    this.#transfers.set(key, controller);
    const finish = (change: Partial<DraftFile>) =>
      runInAction(() => {
        if (this.#transfers.get(key) === controller)
          chat.files = chat.files.map((f) => (f.key === key ? { ...f, ...change } : f));
      });
    try {
      finish({ result: await client.uploadGroupFile(id, file, (progress) => finish({ progress }), controller.signal) });
    } catch (error) {
      finish({ error: failureMessage(error) });
    } finally {
      if (this.#transfers.get(key) === controller) this.#transfers.delete(key);
    }
  }

  removeFile(id: string, key: string) {
    this.#transfers.get(key)?.abort();
    const chat = this.chat(id);
    const index = chat.files.findIndex((file) => file.key === key);
    if (index < 0) return;
    const before = chat.files[index].before;
    if (index === chat.files.length - 1) chat.text = before + chat.text;
    chat.files = chat.files.flatMap((file, i) =>
      i === index ? [] : [i === index + 1 ? { ...file, before: before + file.before } : file]);
  }

  send(id: string) {
    const chat = this.chat(id);
    if (!this.client || chat.files.some((f) => !f.result) || (!chat.text.trim() && !chat.files.length)) return;
    const parts: AssistantChatInputPart[] = [];
    for (const draft of chat.files) {
      if (draft.before.trim()) parts.push({ type: 'text', text: draft.before });
      if (draft.result) parts.push({ type: draft.kind, file_id: draft.result.file_id });
    }
    if (chat.text.trim()) parts.push({ type: 'text', text: chat.text });
    const mentions = this.mentions[id] ?? [];
    const request: SendAssistantGroupMessageRequest = {
      group_id: id,
      parts,
      mentions: mentions.length ? [...mentions] : undefined,
      reply_to_message_id: chat.quote?.message_id,
      idempotency_key: randomUuid(),
    };
    const pending: GroupPending = {
      request,
      files: chat.files.flatMap((f) => f.result ?? []),
      originals: chat.files.map((f) => f.file),
      time: Date.now(),
      error: null,
    };
    chat.pending.push(pending);
    chat.text = '';
    chat.files = [];
    chat.quote = null;
    this.mentions[id] = [];
    void this.retry(id, pending);
  }

  /** 沿用原幂等键重发；Host 释放了未绑定的上传时用保留的原文件续传。 */
  async retry(id: string, pending: GroupPending) {
    const client = this.client;
    const chat = this.chats.get(id);
    const key = pending.request.idempotency_key;
    if (!client || !chat || this.#transfers.has(key)) return;
    const isPending = (p: GroupPending) => p.request.idempotency_key === key;
    if (!chat.pending.some(isPending)) return;
    const transfer = new AbortController();
    this.#transfers.set(key, transfer);
    const current = () => !transfer.signal.aborted && chat.pending.some(isPending);
    const update = (patch: Partial<GroupPending>) =>
      runInAction(() => {
        chat.pending = chat.pending.map((p) => (isPending(p) ? { ...p, ...patch } : p));
      });
    const submit = (request: SendAssistantGroupMessageRequest) =>
      client.command({ type: 'send_assistant_group_message', payload: request }, { signal: transfer.signal });
    update({ error: null });
    try {
      let result;
      try {
        result = await submit(pending.request);
      } catch (error) {
        if (!current() || !pending.originals.length || failureCode(error) !== 'attachment_unavailable') throw error;
        const files: AssistantChatFile[] = [];
        for (const original of pending.originals)
          files.push(await client.uploadGroupFile(id, original, () => {}, transfer.signal));
        if (!current()) return;
        const replacements = new Map(pending.files.map((file, index) => [file.file_id, files[index].file_id]));
        const parts = pending.request.parts.map((part) =>
          part.type === 'text' ? part : { ...part, file_id: replacements.get(part.file_id)! });
        const request = { ...pending.request, parts };
        update({ request, files });
        result = await submit(request);
      }
      if (!current()) return;
      runInAction(() => {
        chat.merge([result.payload]);
        chat.pending = chat.pending.filter((p) => !isPending(p));
      });
      void this.list();
    } catch (error) {
      if (current()) update({ error: failureMessage(error) });
    } finally {
      if (this.#transfers.get(key) === transfer) this.#transfers.delete(key);
    }
  }
}

