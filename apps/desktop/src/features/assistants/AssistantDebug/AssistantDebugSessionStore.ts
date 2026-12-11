import { action, makeObservable, observable, observableRef, runInAction } from 'mobx';
import type {
  AssistantDebugReadRequest,
  AssistantDebugReadResult,
  ConversationItem,
  ConversationOwner,
  ConversationPage,
  MessageId,
  RuntimeEvent,
  SessionViewSnapshot,
  SystemContextSnapshot,
  ToolCallId,
  ToolDetailSnapshot,
} from '@ez-assistant/protocol';
import { RuntimeClientError, type RuntimeClient } from '../../../runtime-client/RuntimeClient';

/** 会话详情随事件重读的最短间隔，与图谱一致。 */
const REFRESH_INTERVAL_MS = 1000;

/** 已读到的会话视图；`observed_*` 供实时投影校准。 */
export type DebugSessionView = Readonly<{
  view: SessionViewSnapshot;
  observed_at_ms: number | null;
  observed_sequence: number;
}>;

export type ClearOutcome = 'cleared' | 'rejected';

type ReadPayload<T extends AssistantDebugReadRequest['type']> = Extract<AssistantDebugReadResult, { type: T }>['payload'];

function failure(error: unknown, fallback = '读取失败，请重试。') {
  return error instanceof Error ? error.message : fallback;
}

function operationId(): string {
  const random =
    typeof crypto.randomUUID === 'function' ? crypto.randomUUID() : `${Date.now()}-${Math.random().toString(16).slice(2)}`;
  return `debug-clear-${random}`;
}

/** 会改变会话正文或状态的产品事件；流式增量由实时投影处理，不触发重读。 */
function eventSession(event: RuntimeEvent): string | null {
  switch (event.type) {
    case 'conversation_committed':
      return event.owner.session_id;
    case 'session_changed':
    case 'session_compaction_finished':
    case 'queue_changed':
    case 'approval_resolved':
    case 'approval_cancelled':
    case 'run_accepted':
    case 'run_started':
    case 'run_finished':
      return event.session_id;
    case 'approval_requested':
      return event.approval.session_id;
    case 'feedback_published':
    case 'feedback_changed':
      return event.request.session_id;
    default:
      return null;
  }
}

/**
 * v0.37.1 调试页的会话详情：全部读取经 `assistant_debug_read`，写入只有清空。
 * 只保存当前打开的一个会话；正文按页向前加载，定位到消息时读取该消息所在页。
 */
export class AssistantDebugSessionStore {
  readonly session_id: string;
  /** 打开时要定位的消息；读到所在页后保留，供界面滚动并高亮。 */
  anchor_message_id: MessageId | null;
  /** 定位失败（消息已被压缩移出或会话已清空）时的说明。 */
  anchor_notice = '';
  current: DebugSessionView | null = null;
  items: ConversationItem[] = [];
  page: ConversationPage | null = null;
  loading = false;
  loading_older = false;
  error = '';
  show_internal = false;
  system_context: SystemContextSnapshot | null = null;
  system_context_loading = false;
  clearing = false;
  /** 清空失败或被拒时的说明。 */
  clear_error = '';
  #read = 0;
  #timer: number | null = null;
  #last_read_at = 0;
  #disposed = false;

  constructor(
    private readonly client: () => RuntimeClient | null,
    session_id: string,
    anchor_message_id: MessageId | null = null,
  ) {
    this.session_id = session_id;
    this.anchor_message_id = anchor_message_id;
    // 助理间来信以内部内容注入，定位时直接展开内部内容。
    this.show_internal = anchor_message_id !== null;
    makeObservable<AssistantDebugSessionStore>(this, {
      anchor_message_id: observable,
      anchor_notice: observable,
      current: observableRef,
      items: observableRef,
      page: observableRef,
      loading: observable,
      loading_older: observable,
      error: observable,
      show_internal: observable,
      system_context: observableRef,
      system_context_loading: observable,
      clearing: observable,
      clear_error: observable,
      setShowInternal: action,
      closeSystemContext: action,
      dismissClearError: action,
    });
  }

  get owner(): ConversationOwner {
    return { type: 'main_session', session_id: this.session_id };
  }

  async #command<T extends AssistantDebugReadRequest['type']>(
    request: Extract<AssistantDebugReadRequest, { type: T }>,
  ): Promise<ReadPayload<T>> {
    const client = this.client();
    if (!client) throw new RuntimeClientError('runtime_unavailable', 'Runtime 当前不可用。');
    const { payload } = await client.command({ type: 'assistant_debug_read', payload: request });
    if (payload.type !== request.type) throw new Error('调试读取返回了不匹配的结果。');
    // 上一行已核对结果种类与请求一致。
    return payload.payload as unknown as ReadPayload<T>;
  }

  /** 读会话视图；有定位目标时正文改读该消息所在页，失败则退回最新页并说明。 */
  async load(): Promise<void> {
    if (this.#disposed) return;
    const read = ++this.#read;
    this.#last_read_at = Date.now();
    runInAction(() => {
      this.loading = true;
    });
    try {
      const result = await this.#command({ type: 'session_view', payload: { session_id: this.session_id } });
      let page = result.snapshot.value.conversation;
      let notice = '';
      const anchor = this.anchor_message_id;
      if (anchor) {
        try {
          const around = await this.#command({
            type: 'page_around_message',
            payload: { owner: this.owner, message_id: anchor },
          });
          page = around.snapshot.value;
        } catch {
          notice = '没有找到送达的那条消息（可能已被上下文压缩移出或会话已清空），以下是最新记录。';
        }
      }
      if (read !== this.#read) return;
      runInAction(() => {
        this.current = {
          view: result.snapshot.value,
          observed_at_ms: result.snapshot.observed_at_ms ?? null,
          observed_sequence: result.snapshot.observed_sequence,
        };
        this.page = page;
        this.items = page.items;
        this.anchor_notice = notice;
        if (notice) this.anchor_message_id = null;
        this.error = '';
      });
    } catch (error) {
      if (read !== this.#read) return;
      runInAction(() => {
        this.error = failure(error);
      });
    } finally {
      if (read === this.#read)
        runInAction(() => {
          this.loading = false;
        });
    }
  }

  /** 向前加载更早一页；代次变化（会话被清空）时整体重读。 */
  async loadOlder(): Promise<void> {
    const page = this.page;
    if (!page?.has_more || !page.previous_cursor || this.loading_older) return;
    const read = this.#read;
    runInAction(() => {
      this.loading_older = true;
    });
    try {
      const result = await this.#command({
        type: 'conversation_page',
        payload: { owner: this.owner, cursor: page.previous_cursor },
      });
      const older = result.snapshot.value;
      if (read !== this.#read) return;
      if (older.generation !== page.generation) {
        void this.load();
        return;
      }
      runInAction(() => {
        const known = new Set(this.items.map((item) => item.message_id));
        this.items = [...older.items.filter((item) => !known.has(item.message_id)), ...this.items];
        this.page = { ...page, previous_cursor: older.previous_cursor, has_more: older.has_more };
      });
    } catch (error) {
      if (read !== this.#read) return;
      runInAction(() => {
        this.error = failure(error);
      });
    } finally {
      runInAction(() => {
        this.loading_older = false;
      });
    }
  }

  /**
   * 本会话的结构变化合并后重读。重读回到最新页：定位只在打开时生效，
   * 之后会话有新内容时以最新进展为准。
   */
  observe(event: RuntimeEvent): void {
    if (eventSession(event) !== this.session_id || this.#timer !== null || this.#disposed) return;
    const delay = Math.max(0, REFRESH_INTERVAL_MS - (Date.now() - this.#last_read_at));
    this.#timer = window.setTimeout(() => {
      this.#timer = null;
      runInAction(() => {
        this.anchor_message_id = null;
      });
      void this.load();
    }, delay);
  }

  setShowInternal(show: boolean): void {
    this.show_internal = show;
  }

  async openSystemContext(): Promise<void> {
    if (this.system_context_loading) return;
    runInAction(() => {
      this.system_context_loading = true;
      this.error = '';
    });
    try {
      const result = await this.#command({ type: 'system_context', payload: { session_id: this.session_id } });
      runInAction(() => {
        this.system_context = result.snapshot;
      });
    } catch (error) {
      runInAction(() => {
        this.error = failure(error, '无法读取系统提示。');
      });
    } finally {
      runInAction(() => {
        this.system_context_loading = false;
      });
    }
  }

  closeSystemContext(): void {
    this.system_context = null;
  }

  async toolDetail(message_id: MessageId, call_id: ToolCallId): Promise<ToolDetailSnapshot> {
    const result = await this.#command({
      type: 'tool_detail',
      payload: { owner: this.owner, message_id, call_id },
    });
    return result.snapshot.value;
  }

  /**
   * 带当前代次清空。被拒（会话刚开始执行、代次已变或有待主人确认）时说明原因并重读，
   * 不自动重试。
   */
  async clear(): Promise<ClearOutcome> {
    const client = this.client();
    const current = this.current;
    if (!client || !current || this.clearing) return 'rejected';
    runInAction(() => {
      this.clearing = true;
      this.clear_error = '';
    });
    try {
      await client.command({
        type: 'clear_assistant_debug_session',
        payload: {
          session_id: this.session_id,
          operation_id: operationId(),
          expected_generation: current.view.conversation_generation,
        },
      });
      runInAction(() => {
        this.anchor_message_id = null;
        this.anchor_notice = '';
      });
      await this.load();
      return 'cleared';
    } catch (error) {
      runInAction(() => {
        this.clear_error = clearFailure(error);
      });
      await this.load();
      return 'rejected';
    } finally {
      runInAction(() => {
        this.clearing = false;
      });
    }
  }

  dismissClearError(): void {
    this.clear_error = '';
  }

  dispose(): void {
    this.#disposed = true;
    this.#read += 1;
    if (this.#timer !== null) window.clearTimeout(this.#timer);
    this.#timer = null;
  }
}

function clearFailure(error: unknown): string {
  if (error instanceof RuntimeClientError) {
    if (error.code === 'snapshot_stale') return '会话已经变化，已刷新，请确认后重试。';
    if (error.code === 'session_not_idle') return '会话当前不空闲（执行中、排队、待回答、待审批或有待主人确认的事项），已刷新。';
  }
  return failure(error, '清空失败，请重试。');
}
