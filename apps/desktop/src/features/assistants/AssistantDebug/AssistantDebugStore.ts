import { action, makeObservable, observable, observableRef, runInAction } from 'mobx';
import type {
  AssistantDebugGraph,
  AssistantPeerExchange,
  AssistantPeerExchangeCursor,
  RuntimeEvent,
  ScheduleExecutionSummary,
} from '@ez-assistant/protocol';
import type { RuntimeClient } from '../../../runtime-client/RuntimeClient';
import { AssistantDebugSessionStore } from './AssistantDebugSessionStore';

/** 图谱随事件重读的最短间隔。 */
const REFRESH_INTERVAL_MS = 1000;
const EXCHANGE_PAGE_SIZE = 50;
const EXECUTION_PAGE_SIZE = 10;

/** 图谱画布的平移与缩放；为空时按窗口自动适应。 */
export type GraphViewport = Readonly<{ x: number; y: number; scale: number }>;

export type DebugDrawer =
  | { kind: 'exchanges'; peer_id: string }
  | { kind: 'matters'; contact_id: string }
  | { kind: 'schedule'; schedule_id: string };

/** 抽屉中的有界列表；只保存当前抽屉的一份。 */
type DrawerList<T> = {
  items: T[];
  loading: boolean;
  error: string;
  /** 通信记录的下一页游标；计划执行记录只读首页。 */
  next_cursor: AssistantPeerExchangeCursor | null;
};

function emptyList<T>(): DrawerList<T> {
  return { items: [], loading: false, error: '', next_cursor: null };
}

function failure(error: unknown) {
  return error instanceof Error ? error.message : '读取失败，请重试。';
}

/** 产品事件涉及的会话；与助理无关的事件返回空。 */
function eventSession(event: RuntimeEvent): string | null {
  switch (event.type) {
    case 'session_created':
      return event.session.session_id;
    case 'feedback_published':
    case 'feedback_changed':
      return event.request.session_id;
    case 'approval_requested':
      return event.approval.session_id;
    case 'conversation_committed':
      return event.owner.session_id;
    case 'session_changed':
    case 'session_deleted':
    case 'session_compaction_finished':
    case 'session_title_generation_finished':
    case 'queue_changed':
    case 'approval_resolved':
    case 'approval_cancelled':
    case 'run_accepted':
    case 'run_started':
    case 'run_cancelling':
    case 'run_finished':
      return event.session_id;
    default:
      return null;
  }
}

/**
 * v0.37.1 助理调试图谱：一次只看一位助理，按产品事件合并重读（至少间隔一秒）。
 * 图谱是 Runtime 查询结果的只读投影，不在前端拼装或修改。
 */
export class AssistantDebugStore {
  assistant_id: string | null = null;
  graph: AssistantDebugGraph | null = null;
  loading = false;
  error = '';
  drawer: DebugDrawer | null = null;
  exchanges: DrawerList<AssistantPeerExchange> = emptyList();
  executions: DrawerList<ScheduleExecutionSummary> = emptyList();
  show_archived = false;
  /** 展开的工作区卡片；重读图谱时保留，换助理或关闭调试页时清空。 */
  expanded_workspaces: ReadonlySet<string> = new Set();
  /** 打开的会话详情；为空时显示图谱。 */
  detail: AssistantDebugSessionStore | null = null;
  /** 进出会话详情时保留；换助理时重置。 */
  viewport: GraphViewport | null = null;
  #read = 0;
  #drawer_read = 0;
  #timer: number | null = null;
  #last_read_at = 0;

  constructor(private readonly client: () => RuntimeClient | null) {
    makeObservable<AssistantDebugStore>(this, {
      assistant_id: observable,
      graph: observableRef,
      loading: observable,
      error: observable,
      drawer: observableRef,
      exchanges: observableRef,
      executions: observableRef,
      show_archived: observable,
      expanded_workspaces: observableRef,
      detail: observableRef,
      viewport: observableRef,
      setViewport: action,
      open: action,
      openSession: action,
      closeSession: action,
      close: action,
      openDrawer: action,
      closeDrawer: action,
      setShowArchived: action,
      toggleWorkspace: action,
    });
  }

  /** 打开或切换到某位助理的图谱；同一助理重复打开只重读。 */
  open(assistant_id: string): void {
    if (this.assistant_id !== assistant_id) {
      this.close();
      this.assistant_id = assistant_id;
    }
    void this.refresh();
  }

  close(): void {
    this.#read += 1;
    this.#cancelTimer();
    this.assistant_id = null;
    this.graph = null;
    this.error = '';
    this.loading = false;
    this.closeDrawer();
    this.closeSession();
    this.viewport = null;
    this.expanded_workspaces = new Set();
  }

  setViewport(viewport: GraphViewport | null): void {
    this.viewport = viewport;
  }

  /** 进入会话详情；可指定要定位的消息（来自通信记录）。抽屉随之关闭。 */
  openSession(session_id: string, anchor_message_id: string | null = null): void {
    this.detail?.dispose();
    this.closeDrawer();
    this.detail = new AssistantDebugSessionStore(this.client, session_id, anchor_message_id);
    void this.detail.load();
  }

  closeSession(): void {
    this.detail?.dispose();
    this.detail = null;
  }

  setShowArchived(show: boolean): void {
    this.show_archived = show;
  }

  toggleWorkspace(key: string): void {
    const next = new Set(this.expanded_workspaces);
    if (!next.delete(key)) next.add(key);
    this.expanded_workspaces = next;
  }

  async refresh(): Promise<void> {
    const client = this.client();
    const assistant_id = this.assistant_id;
    if (!client || !assistant_id) return;
    const read = ++this.#read;
    this.#last_read_at = Date.now();
    runInAction(() => {
      this.loading = true;
    });
    try {
      const { payload } = await client.command({ type: 'get_assistant_debug_graph', payload: { assistant_id } });
      if (read !== this.#read || this.client() !== client) return;
      runInAction(() => {
        this.graph = payload;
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

  /** 只处理与当前助理有关的结构与状态变化；流式增量不触发重读。 */
  observe(event: RuntimeEvent): void {
    const assistant_id = this.assistant_id;
    if (!assistant_id) return;
    this.detail?.observe(event);
    if (this.#relevant(event, assistant_id)) this.#scheduleRefresh();
  }

  #relevant(event: RuntimeEvent, assistant_id: string): boolean {
    switch (event.type) {
      case 'assistant_changed':
      case 'assistant_chat_changed':
      case 'assistant_contacts_changed':
      case 'assistant_confirmations_changed':
      case 'assistant_channels_changed':
      case 'assistant_deleted':
        return (
          event.assistant_id === assistant_id ||
          (this.graph?.peers.some((peer) => peer.assistant_id === event.assistant_id) ?? false)
        );
      case 'assistant_groups_changed':
        return true;
      default: {
        const session_id = eventSession(event);
        if (!session_id) return false;
        // 新的工作会话与分身会话还不在图谱中，按身份前缀先重读。
        return (
          session_id.startsWith('work_') ||
          session_id.startsWith('reception_') ||
          (this.graph?.sessions.some((session) => session.summary.session_id === session_id) ?? false)
        );
      }
    }
  }

  #scheduleRefresh(): void {
    if (this.#timer !== null) return;
    const delay = Math.max(0, REFRESH_INTERVAL_MS - (Date.now() - this.#last_read_at));
    this.#timer = window.setTimeout(() => {
      this.#timer = null;
      void this.refresh();
    }, delay);
  }

  #cancelTimer(): void {
    if (this.#timer !== null) window.clearTimeout(this.#timer);
    this.#timer = null;
  }

  openDrawer(drawer: DebugDrawer): void {
    this.drawer = drawer;
    this.#drawer_read += 1;
    this.exchanges = emptyList();
    this.executions = emptyList();
    if (drawer.kind === 'exchanges') void this.loadExchanges();
    if (drawer.kind === 'schedule') void this.loadExecutions();
  }

  closeDrawer(): void {
    this.#drawer_read += 1;
    this.drawer = null;
    this.exchanges = emptyList();
    this.executions = emptyList();
  }

  /** 读通信记录的首页或下一页；新页追加在后。 */
  async loadExchanges(): Promise<void> {
    const client = this.client();
    const drawer = this.drawer;
    const assistant_id = this.assistant_id;
    if (!client || !assistant_id || drawer?.kind !== 'exchanges' || this.exchanges.loading) return;
    const read = this.#drawer_read;
    const before = this.exchanges.next_cursor;
    runInAction(() => {
      this.exchanges = { ...this.exchanges, loading: true, error: '' };
    });
    try {
      const { payload } = await client.command({
        type: 'list_assistant_peer_exchanges',
        payload: {
          assistant_id,
          peer_id: drawer.peer_id,
          before: before ?? undefined,
          limit: EXCHANGE_PAGE_SIZE,
        },
      });
      if (read !== this.#drawer_read) return;
      runInAction(() => {
        this.exchanges = {
          items: [...this.exchanges.items, ...payload.exchanges],
          loading: false,
          error: '',
          next_cursor: payload.next_cursor,
        };
      });
    } catch (error) {
      if (read !== this.#drawer_read) return;
      runInAction(() => {
        this.exchanges = { ...this.exchanges, loading: false, error: failure(error) };
      });
    }
  }

  async loadExecutions(): Promise<void> {
    const client = this.client();
    const drawer = this.drawer;
    if (!client || drawer?.kind !== 'schedule') return;
    const read = this.#drawer_read;
    runInAction(() => {
      this.executions = { ...this.executions, loading: true, error: '' };
    });
    try {
      const { payload } = await client.command({
        type: 'list_schedule_executions',
        payload: { schedule_id: drawer.schedule_id, page: { limit: EXECUTION_PAGE_SIZE } },
      });
      if (read !== this.#drawer_read) return;
      runInAction(() => {
        this.executions = { items: payload.executions, loading: false, error: '', next_cursor: null };
      });
    } catch (error) {
      if (read !== this.#drawer_read) return;
      runInAction(() => {
        this.executions = { ...this.executions, loading: false, error: failure(error) };
      });
    }
  }

  dispose(): void {
    this.close();
  }
}
