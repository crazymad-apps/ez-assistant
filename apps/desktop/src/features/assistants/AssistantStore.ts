import { makeAutoObservable, observableRef, observableShallow, runInAction } from 'mobx';
import type {
  AssistantChatFile,
  AssistantChatMessage,
  AssistantChatInputPart,
  AssistantChatPart,
  AssistantListItem,
  CustomAgentSelection,
  RuntimeEvent,
  SendAssistantMessageRequest,
} from '@ez-assistant/protocol';
import type { NavigationStore } from '../../stores/NavigationStore';
import type { RuntimeClient } from '../../runtime-client/RuntimeClient';
import { randomUuid } from '../../platform/randomUuid';
import { GroupStore } from './GroupStore';
import { AssistantDebugStore } from './AssistantDebug/AssistantDebugStore';
import { AssistantDebugSwitch } from './AssistantDebug/AssistantDebugSwitch';
import { AssistantStatusStore } from './AssistantStatus/AssistantStatusStore';

export type AssistantSettingsTarget = { kind: 'create'; agent?: CustomAgentSelection } | { kind: 'edit'; id: string };
export type AssistantDialog =
  | { kind: 'delete'; id: string }
  | { kind: 'create_group' }
  | { kind: 'dissolve_group'; id: string };
type ReadingPosition = { top: number; following?: boolean; anchor?: string; offset?: number };

/** 私聊与内置群共用的待确认消息：请求带幂等键，用正式历史核销。 */
export type PendingMessage<R extends { idempotency_key: string } = SendAssistantMessageRequest> = {
  request: R;
  files: AssistantChatFile[];
  originals: File[];
  time: number;
  error: string | null;
};
export function chatExcerpt(message: { parts: readonly AssistantChatPart[] }, separator = ' · ') {
  return message.parts.map((part) => part.type === 'text' ? part.text
    : (part.type === 'image' ? '[图片] ' : '[文件] ') + part.file.original_name).join(separator);
}
export type DraftFile = { kind: 'image' | 'file'; before: string; key: string; file: File; progress?: number; result?: AssistantChatFile; error?: string };
export function failureMessage(error: unknown) {
  return error instanceof Error ? error.message : '操作失败，请重试。';
}
function failureCode(error: unknown) {
  return error instanceof Error && 'code' in error ? error.code : undefined;
}
export function assistantPath(id: string) {
  return '/assistants/' + encodeURIComponent(id);
}
/** 私聊文件的资源前缀。 */
export function chatFilesPath(id: string) {
  return assistantPath(id) + '/chat/files';
}
/** 内置群文件的资源前缀。 */
export function groupFilesPath(group_id: string) {
  return '/assistant-groups/' + encodeURIComponent(group_id) + '/files';
}

type ChatMessageShape = {
  message_id: string;
  sequence: number;
  client_idempotency_key?: string | null;
  parts: AssistantChatPart[];
};

/** 一条聊天（私聊或内置群）的已读消息、待确认消息与输入草稿；消息按序号合并。 */
export class AssistantChat<
  M extends ChatMessageShape = AssistantChatMessage,
  R extends { idempotency_key: string } = SendAssistantMessageRequest,
> {
  messages: M[] = [];
  pending: PendingMessage<R>[] = [];
  files: DraftFile[] = [];
  text = '';
  quote: M | null = null;
  typing = false;
  loaded = false;
  older_loading = false;
  cursor: number | null = null;
  error = '';
  constructor() {
    makeAutoObservable(this, { messages: observableShallow, pending: observableShallow, files: observableShallow });
  }
  get by_id() {
    return new Map(this.messages.map((message) => [message.message_id, message]));
  }

  merge(messages: M[]) {
    if (this.pending.length) {
      const receipts = new Set(messages.map((message) => message.client_idempotency_key));
      this.pending = this.pending.filter((p) => !receipts.has(p.request.idempotency_key));
    }
    const by_sequence = new Map(this.messages.map((m) => [m.sequence, m]));
    for (const message of messages) by_sequence.set(message.sequence, message);
    this.messages = [...by_sequence.values()].sort((a, b) => a.sequence - b.sequence);
  }
}

export class AssistantStore {
  client: RuntimeClient | null = null;
  items: AssistantListItem[] = [];
  chats = new Map<string, AssistantChat>();
  loading = true;
  error = '';
  notice = '';
  deleted: string | null = null;
  dialog: AssistantDialog | null = null;
  /** 当前打开的设置页；打开时占用左栏和中栏。 */
  settings: AssistantSettingsTarget | null = null;
  settings_dirty = false;
  /** 设置页有未保存的修改时，待主人确认后再继续的操作。 */
  pending_leave: (() => void) | null = null;
  get mode() {
    return this.navigation.mode;
  }
  get selected() {
    return this.navigation.selected_assistant_id;
  }
  /** 内置群；选中群时中栏与右侧栏显示该群，与选中助理互斥。 */
  readonly groups = new GroupStore(() => this.client);
  selected_group: string | null = null;
  /** v0.37.1 开发者开关与调试图谱；开关关闭时调试页不显示。 */
  readonly debug_switch = new AssistantDebugSwitch();
  readonly debug = new AssistantDebugStore(() => this.client);
  /** 助理实时工作状态（空闲 / 工作中 / 异常）投影，驱动顶栏三态指示灯与工作说明。 */
  readonly status = new AssistantStatusStore(() => this.client);
  /** 中栏显示选中助理的调试图谱；切换助理时跟随，离开助理私聊时关闭。 */
  debug_open = false;
  navigation_revision = 0;
  positions: Record<string, ReadingPosition> = {};
  /** 外部渠道连接的变化计数；连接列表由右侧栏按此重读，不在 Store 保存 Runtime 投影副本。 */
  channel_revisions: Record<string, number> = {};
  /**
   * 联系人接待的变化计数（联系人列表与联系人私聊）；只读视图按此重读。联系人往来不进入主人私聊、
   * 不刷新助理列表、不显示“正在输入”。
   */
  contact_revisions: Record<string, number> = {};
  /** 待确认委托与交付的变化计数；私聊上方的待确认区按此重读，不在前端保存权威副本。 */
  confirmation_revisions: Record<string, number> = {};
  /** 分身提交的助理记忆申请的变化计数；右侧栏「记忆申请」按此重读。 */
  memory_request_revisions: Record<string, number> = {};
  /** 订阅的变化计数（定义、收到事件与送达）；订阅列表按此重读。 */
  subscription_revisions: Record<string, number> = {};
  /** 右侧栏请求聊天区定位到某条消息；聊天区处理后清除。 */
  jump_request: { assistant_id: string; message_id: string; revision: number } | null = null;
  /** 聊天区或状态面板请求打开右侧栏模型选择器；右侧栏处理后清除。 */
  model_picker_request: { assistant_id: string; revision: number } | null = null;
  #transfers = new Map<string, AbortController>();
  #older_reads = new Map<string, Promise<void>>();
  #list_read = 0;
  #reads = new Map<string, number>();
  #typing_events = new Map<string, number>();
  constructor(
    readonly navigation: NavigationStore,
    readonly save: () => void,
  ) {
    makeAutoObservable(
      this,
      { client: observableRef, items: observableShallow, dialog: observableRef, settings: observableRef, pending_leave: observableRef, navigation: false, save: false, groups: false, debug_switch: false, debug: false, status: false },
      { autoBind: true },
    );
  }
  get active() {
    return this.items.find((item) => item.assistant_id === this.selected);
  }
  /** 当前打开的群；群已解散或尚未读到列表时为空。 */
  get active_group() {
    return this.groups.find(this.selected_group);
  }
  get preference() {
    return {
      mode: this.mode,
      selected: this.selected,
      group: this.selected_group,
      positions: { ...this.positions },
      panel_open: this.navigation.assistant_panel_open,
    };
  }
  restore(value: unknown) {
    if (!value || typeof value !== 'object' || !('mode' in value)) return;
    this.navigation.mode = value.mode === 'assistant' ? 'assistant' : 'collaboration';
    this.navigation.selected_assistant_id =
      'selected' in value && typeof value.selected === 'string' ? value.selected : null;
    this.selected_group = 'group' in value && typeof value.group === 'string' ? value.group : null;
    // 右侧栏展开状态：只在助理模式内记忆，切换助理时保持不变，首次进入默认收起。
    this.navigation.assistant_panel_open = 'panel_open' in value && value.panel_open === true;
    if ('positions' in value && value.positions && typeof value.positions === 'object') {
      const positions: Record<string, ReadingPosition> = Object.create(null);
      for (const [id, saved] of Object.entries(value.positions)) {
        const position = typeof saved === 'number' ? { top: saved } : saved;
        if (!position || typeof position.top !== 'number' || !Number.isFinite(position.top) || position.top < 0)
          continue;
        positions[id] = {
          top: position.top,
          following: position.following === true,
          anchor: typeof position.anchor === 'string' ? position.anchor : undefined,
          offset: Number.isFinite(position.offset) ? position.offset : 0,
        };
      }
      this.positions = positions;
    }
  }

  position(id: string, value: ReadingPosition) {
    this.positions[id] = value;
    this.save();
  }
  openDialog(dialog: AssistantDialog | AssistantSettingsTarget | null) {
    if (!dialog || dialog.kind === 'delete' || dialog.kind === 'create_group' || dialog.kind === 'dissolve_group') {
      this.dialog = dialog;
      return;
    }
    if (dialog.kind === 'edit' && this.settings?.kind === 'edit' && this.settings.id === dialog.id) return;
    this.leaveSettings(() => {
      // 右侧栏跟随选中的助理，编辑时一并选中，避免两处显示不同的助理。
      if (dialog.kind === 'edit') this.select(dialog.id);
      this.settings = dialog;
    });
  }
  setSettingsDirty(dirty: boolean) {
    this.settings_dirty = dirty;
  }
  /** 离开设置页的统一检查：没有未保存的修改时立即继续，否则等主人确认。 */
  leaveSettings(next: () => void = () => {}) {
    if (this.settings && this.settings_dirty) {
      this.pending_leave = next;
      return;
    }
    this.closeSettings();
    next();
  }
  resolveLeave(discard: boolean) {
    const next = this.pending_leave;
    this.pending_leave = null;
    if (!discard) return;
    this.closeSettings();
    next?.();
  }
  closeSettings() {
    this.settings = null;
    this.settings_dirty = false;
    this.pending_leave = null;
  }
  get panel_open() {
    return this.navigation.assistant_panel_open;
  }
  setPanelOpen(open: boolean) {
    this.navigation.assistant_panel_open = open;
    this.save();
  }
  requestJump(assistant_id: string, message_id: string) {
    this.jump_request = { assistant_id, message_id, revision: (this.jump_request?.revision ?? 0) + 1 };
  }
  clearJump(revision: number) {
    if (this.jump_request?.revision === revision) this.jump_request = null;
  }
  /** 打开右侧栏并聚焦弹出指定助理的模型选择器。 */
  requestModelPicker(assistant_id: string) {
    this.setPanelOpen(true);
    this.model_picker_request = {
      assistant_id,
      revision: (this.model_picker_request?.revision ?? 0) + 1,
    };
  }
  clearModelPickerRequest(revision: number) {
    if (this.model_picker_request?.revision === revision) this.model_picker_request = null;
  }
  /** 打开选中助理的调试图谱。 */
  openDebug() {
    if (!this.selected || !this.debug_switch.enabled) return;
    this.leaveSettings(() => {
      this.debug_open = true;
      this.selected_group = null;
      if (this.selected) this.debug.open(this.selected);
    });
  }
  closeDebug() {
    this.debug_open = false;
    this.debug.close();
  }
  setMode(mode: typeof this.mode) {
    this.leaveSettings(() => {
      if (mode !== 'assistant') this.closeDebug();
      this.navigation.mode = mode;
      this.save();
      if (mode === 'assistant' && this.selected) void this.refresh(this.selected);
    });
  }
  select(id: string | null) {
    this.leaveSettings(() => {
      this.navigation_revision += 1;
      this.navigation.selected_assistant_id = id;
      this.selected_group = null;
      this.deleted = null;
      this.notice = '';
      this.navigation.mode = 'assistant';
      this.save();
      if (id) void this.refresh(id);
      if (this.debug_open && id) this.debug.open(id);
      else if (this.debug_open) this.closeDebug();
    });
  }
  /** 打开内置群；保留选中的助理，回到助理时仍是原来那位。 */
  selectGroup(id: string) {
    this.leaveSettings(() => {
      this.closeDebug();
      this.navigation_revision += 1;
      this.selected_group = id;
      this.deleted = null;
      this.notice = '';
      this.navigation.mode = 'assistant';
      this.save();
      void this.groups.refresh(id);
    });
  }
  /** 离开已解散的群，回到之前的助理。 */
  closeGroup() {
    this.selected_group = null;
    this.save();
  }
  chat(id: string) {
    let chat = this.chats.get(id);
    if (!chat) {
      chat = new AssistantChat();
      this.chats.set(id, chat);
    }
    return chat;
  }
  connect(client: RuntimeClient | null) {
    const changed = this.client !== client;
    if (changed) {
      for (const upload of this.#transfers.values()) upload.abort();
      for (const chat of this.chats.values()) {
        chat.files = chat.files.map((file) =>
          file.result || file.error ? file : { ...file, error: '上传连接已中断' },
        );
        chat.pending = chat.pending.map((message) => ({ ...message, error: message.error ?? '发送结果尚未确认' }));
      }
      this.#transfers.clear();
    }
    this.client = client;
    this.groups.connect(client, changed);
    if (!client) return;
    if (changed && this.debug.assistant_id) void this.debug.refresh();
    if (changed && this.status.assistant_id) void this.status.refresh();
    for (const [id, chat] of this.chats) {
      void this.refresh(id, false, true);
      void this.retryChat(id, chat, client);
    }
    void this.list().then(() => {
      if (client === this.client && this.selected && !this.chats.has(this.selected)) void this.refresh(this.selected);
    });
  }

  private async retryChat(id: string, chat: AssistantChat, client: RuntimeClient) {
    for (const pending of chat.pending.filter((p) => p.error)) {
      if (this.client !== client || this.chats.get(id) !== chat) return;
      await this.retry(id, pending);
    }
  }
  dispose() {
    this.connect(null);
    this.chats.clear();
    this.items = [];
    this.dialog = null;
    this.closeSettings();
    this.closeDebug();
    this.status.dispose();
    this.groups.dispose();
    this.#older_reads.clear();
    this.#typing_events.clear();
    this.#reads.clear();
  }
  async list() {
    const client = this.client;
    if (!client) return;
    const read = ++this.#list_read;
    try {
      const { payload } = await client.command({ type: 'list_assistants', payload: {} });
      if (client !== this.client || read !== this.#list_read) return;
      runInAction(() => {
        const previously_open = this.active;
        this.items = payload.assistants;
        if (previously_open && !this.active && this.mode === 'assistant') {
          // 列表可能跳过配置损坏的一行。保留草稿，由单聊读取或删除事件确认是否已删除。
          this.items = [...this.items, previously_open];
          void this.refresh(previously_open.assistant_id);
        }
        this.error = '';
        if (!this.deleted && !this.active) {
          const previous = this.selected;
          this.navigation.selected_assistant_id = this.items[0]?.assistant_id ?? null;
          if (this.selected !== previous) this.save();
        }
      });
    } catch (error) {
      if (client === this.client && read === this.#list_read)
        runInAction(() => {
          this.error = failureMessage(error);
        });
    } finally {
      if (client === this.client && read === this.#list_read)
        runInAction(() => {
          this.loading = false;
        });
    }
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

  async refresh(id: string, older = false, reconnect = false) {
    const client = this.client;
    if (!client) return;
    const chat = this.chat(id);
    if (older && (!chat.cursor || chat.older_loading)) return;
    const key = id + (older ? '/older' : '/latest');
    const read = (this.#reads.get(key) ?? 0) + 1;
    this.#reads.set(key, read);
    const current = () => client === this.client && this.chats.get(id) === chat && this.#reads.get(key) === read;
    const typing_version = this.#typing_events.get(id);
    if (older) chat.older_loading = true;
    try {
      const previous = (reconnect ? chat.messages[0] : chat.messages.at(-1))?.sequence;
      let cursor = older ? chat.cursor : null;
      const messages: AssistantChatMessage[] = [];
      let typing = false;
      do {
        const { payload } = await client.command({
          type: 'get_assistant_chat',
          payload: { assistant_id: id, before_sequence: cursor, limit: 50 },
        });
        if (!current()) return;
        if (!messages.length) typing = payload.typing;
        messages.push(...payload.messages);
        cursor = payload.next_cursor;
      } while (!older && previous !== undefined && cursor !== null && cursor > previous + 1);
      runInAction(() => {
        if (older || reconnect || !chat.loaded) chat.cursor = cursor;
        if (!older && this.#typing_events.get(id) === typing_version) chat.typing = typing;
        chat.merge(messages);
        chat.loaded = true;
        chat.error = '';
      });
    } catch (error) {
      if (current()) {
        const code = failureCode(error);
        if (code === 'assistant_not_found' || code === 'assistant_deleting') {
          this.remove(id, true);
        } else {
          runInAction(() => { chat.error = failureMessage(error); });
        }
      }
    } finally {
      if (older && this.chats.get(id) === chat)
        runInAction(() => {
          chat.older_loading = false;
        });
    }
  }
  remove(id: string, external: boolean) {
    this.items = this.items.filter((item) => item.assistant_id !== id);
    for (const file of this.chats.get(id)?.files ?? []) this.#transfers.get(file.key)?.abort();
    for (const p of this.chats.get(id)?.pending ?? []) this.#transfers.get(p.request.idempotency_key)?.abort();
    this.chats.delete(id);
    this.#typing_events.delete(id);
    delete this.positions[id];
    delete this.confirmation_revisions[id];
    delete this.memory_request_revisions[id];
    delete this.subscription_revisions[id];
    if (this.dialog?.kind === 'delete' && this.dialog.id === id) this.dialog = null;
    if (this.settings?.kind === 'edit' && this.settings.id === id) this.closeSettings();
    if (this.navigation.selected_assistant_id === id) {
      if (external) this.deleted = id;
      else this.select(this.items[0]?.assistant_id ?? null);
    }
    this.save();
  }
  observe(event: RuntimeEvent) {
    this.groups.observe(event);
    this.debug.observe(event);
    this.status.observe(event);
    if (
      (event.type === 'assistant_typing' || event.type === 'assistant_chat_changed') &&
      event.contact_id
    ) {
      if (event.type === 'assistant_chat_changed') this.bumpContacts(event.assistant_id);
      return;
    }
    if (event.type === 'assistant_contacts_changed') {
      this.bumpContacts(event.assistant_id);
      return;
    }
    if (event.type === 'assistant_memory_requests_changed') {
      this.memory_request_revisions[event.assistant_id] =
        (this.memory_request_revisions[event.assistant_id] ?? 0) + 1;
      return;
    }
    if (event.type === 'subscriptions_changed') {
      this.subscription_revisions[event.assistant_id] =
        (this.subscription_revisions[event.assistant_id] ?? 0) + 1;
      return;
    }
    if (event.type === 'assistant_confirmations_changed') {
      this.confirmation_revisions[event.assistant_id] =
        (this.confirmation_revisions[event.assistant_id] ?? 0) + 1;
      return;
    }
    if (event.type === 'assistant_typing') {
      this.#typing_events.set(event.assistant_id, (this.#typing_events.get(event.assistant_id) ?? 0) + 1);
      const chat = this.chats.get(event.assistant_id);
      if (chat) chat.typing = event.typing;
    } else if (event.type === 'assistant_channels_changed') {
      this.channel_revisions[event.assistant_id] = (this.channel_revisions[event.assistant_id] ?? 0) + 1;
    } else if (event.type === 'assistant_deleted') {
      this.remove(event.assistant_id, true);
      void this.list();
    } else if (event.type === 'assistant_changed' || event.type === 'assistant_chat_changed') {
      void this.list();
      if (event.type === 'assistant_chat_changed') {
        const chat = this.chats.get(event.assistant_id);
        if (chat) {
          const earliest_recent = chat.messages.at(-50)?.sequence;
          if (
            earliest_recent !== undefined &&
            event.sequence < earliest_recent &&
            chat.messages.some((m) => m.sequence === event.sequence)
          )
            void this.refreshMessage(event.assistant_id, event.sequence, chat);
          else void this.refresh(event.assistant_id);
        }
      }
    }
  }
  private bumpContacts(id: string) {
    this.contact_revisions[id] = (this.contact_revisions[id] ?? 0) + 1;
  }
  private async refreshMessage(id: string, sequence: number, chat: AssistantChat) {
    const client = this.client;
    if (!client) return;
    try {
      const { payload } = await client.command({
        type: 'get_assistant_chat',
        payload: { assistant_id: id, before_sequence: sequence + 1, limit: 1 },
      });
      if (this.client === client && this.chats.get(id) === chat && payload.messages[0]?.sequence === sequence)
        chat.merge(payload.messages);
    } catch {
      /* 重连时重新读取已加载的页面。 */
    }
  }

  async upload(id: string, file: File, key: string = randomUuid(), kind: DraftFile['kind'] = 'file', offset?: number) {
    const client = this.client;
    if (!client) return;
    const chat = this.chat(id);
    const existing = chat.files.find((item) => item.key === key);
    if (existing) {
      chat.files = chat.files.map((item) => item.key === key ? { ...item, error: undefined, progress: 0 } : item);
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
      const result = await client.uploadAssistantFile(id, file, (progress) => finish({ progress }), controller.signal);
      finish({ result });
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
    chat.files = chat.files.flatMap((file, i) => i === index ? [] :
      [i === index + 1 ? { ...file, before: before + file.before } : file]);
  }
  send(id: string) {
    const chat = this.chat(id);
    if (!this.client || chat.files.some((f) => !f.result) || (!chat.text.trim() && !chat.files.length)) return;
    const files = chat.files.flatMap((f) => f.result ?? []);
    const parts: AssistantChatInputPart[] = [];
    for (const draft of chat.files) {
      if (draft.before.trim()) parts.push({ type: 'text', text: draft.before });
      if (draft.result) parts.push({ type: draft.kind, file_id: draft.result.file_id });
    }
    if (chat.text.trim()) parts.push({ type: 'text', text: chat.text });
    const request: SendAssistantMessageRequest = {
      assistant_id: id,
      parts,
      reply_to_message_id: chat.quote?.message_id,
      idempotency_key: randomUuid(),
    };
    const pending = { request, files, originals: chat.files.map((f) => f.file), time: Date.now(), error: null };
    chat.pending.push(pending);
    chat.text = '';
    chat.files = [];
    chat.quote = null;
    void this.retry(id, pending);
  }
  async retry(id: string, pending: PendingMessage) {
    const client = this.client;
    const chat = this.chats.get(id);
    const key = pending.request.idempotency_key;
    if (!client || !chat || this.#transfers.has(key)) return;
    const isPending = (p: PendingMessage) => p.request.idempotency_key === key;
    if (!chat.pending.some(isPending)) return;
    const transfer = new AbortController();
    this.#transfers.set(key, transfer);
    const current = () => !transfer.signal.aborted && chat.pending.some(isPending);
    const update = (patch: Partial<PendingMessage>) => runInAction(() => {
      chat.pending = chat.pending.map((p) => isPending(p) ? { ...p, ...patch } : p);
    });
    const submit = (request: SendAssistantMessageRequest) =>
      client.command({ type: 'send_assistant_message', payload: request }, { signal: transfer.signal });
    update({ error: null });
    try {
      let result;
      try {
        result = await submit(pending.request);
      } catch (error) {
        if (!current() || !pending.originals.length || failureCode(error) !== 'attachment_unavailable') {
          throw error;
        }
        // Host 可在重启时释放未绑定的上传。用保留的原文件续传，沿用原消息回执。
        const files: AssistantChatFile[] = [];
        for (const original of pending.originals) {
          files.push(await client.uploadAssistantFile(id, original, () => {}, transfer.signal));
        }
        if (!current()) return;
        const replacements = new Map(pending.files.map((file, index) => [file.file_id, files[index].file_id]));
        const parts = pending.request.parts.map(part => part.type === 'text' ? part
          : { ...part, file_id: replacements.get(part.file_id)! });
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
      void this.refresh(id);
    } catch (error) {
      if (current()) update({ error: failureMessage(error) });
    } finally {
      if (this.#transfers.get(key) === transfer) this.#transfers.delete(key);
    }
  }
}
