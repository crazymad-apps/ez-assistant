import { action, computed, makeObservable, observable, runInAction } from 'mobx';
import type { RuntimeEventEnvelope, SessionSummary } from '@ez-assistant/protocol';
import type { RuntimeClient } from '../../runtime-client/RuntimeClient';
import { chatExcerpt } from '../assistants/AssistantStore';
import { notificationText, resolveNotificationContent } from './content';
import { notificationFromEvent, type NotificationTarget } from './types';

export type ActivityNotificationMode = 'collaboration' | 'assistant';

export type ActivityNotificationCategory =
  | 'turn_completed'
  | 'turn_failed'
  | 'approval'
  | 'feedback'
  | 'assistant_message'
  | 'assistant_group_message'
  | 'assistant_confirmation'
  | 'assistant_task_completed'
  | 'agent_notice';

export type ActivityNotificationDestination =
  | Readonly<{ type: 'collaboration_session'; scope: string; target: NotificationTarget }>
  | Readonly<{ type: 'assistant'; assistant_id: string }>
  | Readonly<{ type: 'assistant_group'; group_id: string }>;

export type ActivityNotificationItem = Readonly<{
  id: string;
  dedup_key: string;
  mode: ActivityNotificationMode;
  category: ActivityNotificationCategory;
  title: string;
  summary: string;
  created_at_ms: number;
  read: boolean;
  destination: ActivityNotificationDestination;
}>;

export type ActivityInboxDependencies = Readonly<{
  isViewing: (destination: ActivityNotificationDestination) => boolean;
  sessionSummary: (scope: string, session_id: string) => SessionSummary | undefined;
  isHiddenSession?: (session_id: string) => boolean;
  assistantName: (assistant_id: string) => string | undefined;
  assistantMuted: (assistant_id: string) => boolean;
  groupName: (group_id: string) => string | undefined;
  now?: () => number;
}>;

function isCollaborationSessionSummary(session: Pick<SessionSummary, 'role' | 'proxy'>): boolean {
  return session.role === 'standard' && !session.proxy;
}

const MAX_ITEMS = 40;
const AGENT_NOTIFY_DEDUP_WINDOW_MS = 2500;

/**
 * 跨模式（协作模式 + 助理模式）顶栏通知中心投影：
 * - 统一收集后台任务完成、审批/问答、助理消息、群聊消息与待确认通知；
 * - 当前聚焦窗口内正在查看的目标不自扰，窗口失焦或处于其他会话/模式时触发提醒；
 * - 维护 Moki 火焰奔跑状态（`should_sprint`）与点击召回（`recallSprint`）。
 */
export class ActivityInboxStore {
  readonly items = observable.array<ActivityNotificationItem>([], { deep: false });
  alert_revision = 0;
  recalled_at_revision = 0;
  navigation_revision = 0;
  schedules_open = false;
  plugins_open = false;

  #next_id = 1;
  #disposed = false;
  readonly #agent_notified_ts = new Map<string, number>();

  constructor(private readonly deps: ActivityInboxDependencies) {
    makeObservable(this, {
      alert_revision: observable,
      recalled_at_revision: observable,
      navigation_revision: observable,
      schedules_open: observable,
      plugins_open: observable,
      unread_count: computed,
      has_unread: computed,
      should_sprint: computed,
      sorted_items: computed,
      push: action,
      markRead: action,
      markAllRead: action,
      dismiss: action,
      dismissByDedupKey: action,
      clearAll: action,
      recallSprint: action,
      setSchedulesOpen: action,
      setPluginsOpen: action,
      markDestinationRead: action,
      bumpNavigationRevision: action,
      dispose: action,
    });
  }

  get unread_count(): number {
    let count = 0;
    for (const item of this.items) {
      if (!item.read) count += 1;
    }
    return count;
  }

  get has_unread(): boolean {
    return this.unread_count > 0;
  }

  /** 有未读通知且用户在最新一次提醒后未手动召回 Moki 时，持续触发原地火焰奔跑。 */
  get should_sprint(): boolean {
    return this.unread_count > 0 && this.alert_revision > this.recalled_at_revision;
  }

  get sorted_items(): readonly ActivityNotificationItem[] {
    return [...this.items].sort((left, right) => right.created_at_ms - left.created_at_ms);
  }

  setSchedulesOpen(open: boolean): void {
    this.schedules_open = open;
  }

  setPluginsOpen(open: boolean): void {
    this.plugins_open = open;
  }

  bumpNavigationRevision(): void {
    this.navigation_revision += 1;
  }

  recallSprint(): void {
    this.recalled_at_revision = this.alert_revision;
  }

  push(entry: Readonly<{
    dedup_key: string;
    mode: ActivityNotificationMode;
    category: ActivityNotificationCategory;
    title: string;
    summary: string;
    destination: ActivityNotificationDestination;
    created_at_ms?: number;
    /** 为 false 时静默写入通知列表，不触发 Moki 奔跑提醒（对应 agent `level: "quiet"`）。 */
    wake_sprint?: boolean;
  }>): ActivityNotificationItem | null {
    if (this.#disposed) return null;
    if (this.deps.isViewing(entry.destination)) return null;

    const now = entry.created_at_ms ?? (this.deps.now ? this.deps.now() : Date.now());
    const existing_index = this.items.findIndex((item) => item.dedup_key === entry.dedup_key);
    const next: ActivityNotificationItem = {
      id: existing_index >= 0 ? this.items[existing_index]!.id : `activity-${this.#next_id++}`,
      dedup_key: entry.dedup_key,
      mode: entry.mode,
      category: entry.category,
      title: entry.title,
      summary: entry.summary,
      created_at_ms: now,
      read: false,
      destination: entry.destination,
    };

    if (existing_index >= 0) {
      this.items.splice(existing_index, 1, next);
    } else {
      this.items.unshift(next);
      if (this.items.length > MAX_ITEMS) {
        this.items.splice(MAX_ITEMS);
      }
    }
    if (entry.wake_sprint !== false) {
      this.alert_revision += 1;
    }
    return next;
  }

  markRead(id: string): void {
    const index = this.items.findIndex((item) => item.id === id);
    if (index < 0) return;
    const item = this.items[index]!;
    if (item.read) return;
    this.items.splice(index, 1, { ...item, read: true });
  }

  markAllRead(): void {
    for (let index = 0; index < this.items.length; index += 1) {
      const item = this.items[index]!;
      if (!item.read) {
        this.items.splice(index, 1, { ...item, read: true });
      }
    }
  }

  dismiss(id: string): void {
    const index = this.items.findIndex((item) => item.id === id);
    if (index >= 0) this.items.splice(index, 1);
  }

  dismissByDedupKey(dedup_key: string): void {
    const index = this.items.findIndex((item) => item.dedup_key === dedup_key);
    if (index >= 0) this.items.splice(index, 1);
  }

  clearAll(): void {
    this.items.clear();
  }

  markDestinationRead(destination: Readonly<
    | { type: 'collaboration_session'; scope: string; session_id: string }
    | { type: 'assistant'; assistant_id: string }
    | { type: 'assistant_group'; group_id: string }
  >): void {
    for (let index = 0; index < this.items.length; index += 1) {
      const item = this.items[index]!;
      if (item.read) continue;
      if (
        destination.type === 'collaboration_session'
        && item.destination.type === 'collaboration_session'
        && item.destination.scope === destination.scope
        && item.destination.target.owner.session_id === destination.session_id
      ) {
        this.items.splice(index, 1, { ...item, read: true });
      } else if (
        destination.type === 'assistant'
        && item.destination.type === 'assistant'
        && item.destination.assistant_id === destination.assistant_id
      ) {
        this.items.splice(index, 1, { ...item, read: true });
      } else if (
        destination.type === 'assistant_group'
        && item.destination.type === 'assistant_group'
        && item.destination.group_id === destination.group_id
      ) {
        this.items.splice(index, 1, { ...item, read: true });
      }
    }
  }

  ingestEvent(
    scope: string | null,
    envelope: RuntimeEventEnvelope,
    client: Pick<RuntimeClient, 'command'> | null,
    is_local_runtime: boolean,
  ): void {
    if (this.#disposed || !scope) return;
    const event = envelope.event;

    // 0. Agent / 插件桥主动通知事件（支持 notify / dismiss 与 quiet / normal / important 分级）
    if (event.type === 'agent_notification') {
      if (event.action === 'dismiss') {
        this.dismissByDedupKey(event.dedup_key);
        return;
      }
      const now = this.deps.now ? this.deps.now() : Date.now();
      const wake_sprint = event.level !== 'quiet';
      if (event.mode === 'assistant') {
        if (!is_local_runtime || !event.assistant_id) return;
        if (event.level !== 'important' && this.deps.assistantMuted(event.assistant_id)) return;
        const destination: ActivityNotificationDestination = {
          type: 'assistant',
          assistant_id: event.assistant_id,
        };
        if (this.deps.isViewing(destination)) return;
        this.#agent_notified_ts.set(event.assistant_id, now);
        const title = event.title?.trim() || this.deps.assistantName(event.assistant_id) || '助理';
        const summary = notificationText(event.summary?.trim() || '有新的主动提醒', 160);
        this.push({
          dedup_key: event.dedup_key,
          mode: 'assistant',
          category: 'agent_notice',
          title,
          summary,
          destination,
          created_at_ms: now,
          wake_sprint,
        });
        return;
      }
      if (!event.session_id) return;
      const target: NotificationTarget = {
        kind: 'turn',
        scope,
        owner: { type: 'main_session', session_id: event.session_id },
        run_id: event.dedup_key,
      };
      const destination: ActivityNotificationDestination = {
        type: 'collaboration_session',
        scope,
        target,
      };
      if (this.deps.isViewing(destination)) return;
      const cached = this.deps.sessionSummary(scope, event.session_id);
      const title = event.title?.trim() || cached?.title || '协作会话';
      const summary = notificationText(event.summary?.trim() || '有新的主动提醒', 160);
      this.push({
        dedup_key: event.dedup_key,
        mode: 'collaboration',
        category: 'agent_notice',
        title,
        summary,
        destination,
        created_at_ms: now,
        wake_sprint,
      });
      return;
    }

    // 1. 协作模式事件：任务完成、审批、等待回答、会话删除
    if (event.type === 'session_deleted') {
      runInAction(() => {
        for (let index = this.items.length - 1; index >= 0; index -= 1) {
          const item = this.items[index]!;
          if (
            item.destination.type === 'collaboration_session'
            && item.destination.scope === scope
            && item.destination.target.owner.session_id === event.session_id
          ) {
            this.items.splice(index, 1);
          }
        }
      });
      return;
    }

    if (event.type === 'approval_resolved' || event.type === 'approval_cancelled') {
      this.dismissByDedupKey(`collab:${scope}:${event.session_id}:approval:${event.approval_id}`);
      return;
    }

    if (event.type === 'feedback_published' || event.type === 'feedback_changed') {
      const session_id = event.request.session_id;
      const dedup_key = `collab:${scope}:${session_id}:feedback:${event.request.request_id}`;
      if (event.request.status !== 'pending') {
        this.dismissByDedupKey(dedup_key);
        return;
      }
      if (event.type === 'feedback_published') {
        if (this.#isHiddenSession(session_id)) return;
        const target: NotificationTarget = {
          kind: 'feedback',
          scope,
          owner: { type: 'main_session', session_id },
          run_id: event.request.run_id,
          request_id: event.request.request_id,
        };
        const destination: ActivityNotificationDestination = { type: 'collaboration_session', scope, target };
        if (this.deps.isViewing(destination)) return;
        const question = notificationText(event.request.questions[0]?.question ?? '请查看问题', 120);
        this.#enqueueCollaborationSessionNotification({
          scope,
          session_id,
          dedup_key,
          category: 'feedback',
          fallback_summary: `等待回答：${question}`,
          destination,
          built_notification: null,
          client,
        });
      }
      return;
    }

    if (event.type === 'approval_requested' || (event.type === 'run_finished' && event.status !== 'cancelled')) {
      const built = notificationFromEvent(scope, envelope);
      if (!built) return;
      const session_id = built.target.owner.session_id;
      if (this.#isHiddenSession(session_id)) return;
      const destination: ActivityNotificationDestination = {
        type: 'collaboration_session',
        scope,
        target: built.target,
      };
      if (this.deps.isViewing(destination)) return;

      const dedup_key = built.target.kind === 'approval'
        ? `collab:${scope}:${session_id}:approval:${built.target.approval_id}`
        : `collab:${scope}:${session_id}:turn`;
      const category: ActivityNotificationCategory = built.target.kind === 'approval'
        ? 'approval'
        : event.type === 'run_finished' && event.status === 'completed'
          ? 'turn_completed'
          : 'turn_failed';
      const fallback_summary = built.target.kind === 'approval'
        ? built.body
        : event.type === 'run_finished' && event.status === 'completed'
          ? '任务已完成，点击查看回复。'
          : '任务执行未完成，请查看详情。';

      this.#enqueueCollaborationSessionNotification({
        scope,
        session_id,
        dedup_key,
        category,
        fallback_summary,
        destination,
        built_notification: built.target.kind === 'turn' ? built : null,
        client,
      });
      return;
    }

    // 2. 助理模式事件（仅本机 Runtime 承载助理服务）
    if (!is_local_runtime || !client) return;

    if (event.type === 'assistant_deleted') {
      this.#agent_notified_ts.delete(event.assistant_id);
      runInAction(() => {
        for (let index = this.items.length - 1; index >= 0; index -= 1) {
          const item = this.items[index]!;
          if (item.destination.type === 'assistant' && item.destination.assistant_id === event.assistant_id) {
            this.items.splice(index, 1);
          }
        }
      });
      return;
    }

    if (event.type === 'assistant_chat_changed') {
      const { assistant_id, sequence, contact_id, silent } = event;
      // 显式静默留档消息（publish_message silent=true）或联系人接待往来，不打扰主通知栏。
      if (silent || contact_id) return;
      if (this.deps.assistantMuted(assistant_id)) return;
      const destination: ActivityNotificationDestination = { type: 'assistant', assistant_id };
      if (this.deps.isViewing(destination)) return;

      void (async () => {
        try {
          const page = await client.command({
            type: 'get_assistant_chat',
            payload: { assistant_id, before_sequence: sequence + 1, limit: 1 },
          });
          if (this.#disposed) return;
          const message = page.payload.messages[0];
          if (!message || message.sequence !== sequence) return;
          // 忽略主人在本端主动发出的消息；接收助理回复或外部渠道同步消息。
          if (message.sender !== 'assistant' && !message.channel) return;
          const raw_excerpt = chatExcerpt(message).trim();
          // 防御性过滤空白正文或 NO_REPLY 静默占位，避免订阅巡检误打扰。
          if (!raw_excerpt || raw_excerpt === 'NO_REPLY') return;
          if (this.deps.assistantMuted(assistant_id)) return;
          // 若同一轮中 Agent 已主动调用 notify_user 发出定制通知，不再追加重复的默认聊天提醒。
          const now = this.deps.now ? this.deps.now() : Date.now();
          const last_agent_notify = this.#agent_notified_ts.get(assistant_id) ?? 0;
          if (now - last_agent_notify < AGENT_NOTIFY_DEDUP_WINDOW_MS) return;
          const title = this.deps.assistantName(assistant_id) ?? '助理';
          const excerpt = notificationText(raw_excerpt, 140);
          this.push({
            dedup_key: `assistant:${assistant_id}`,
            mode: 'assistant',
            category: 'assistant_message',
            title,
            summary: excerpt,
            destination,
          });
        } catch {
          /* 查询失败时忽略，避免错误提示噪声。 */
        }
      })();
      return;
    }

    if (event.type === 'assistant_group_chat_changed') {
      const { group_id, sequence } = event;
      const destination: ActivityNotificationDestination = { type: 'assistant_group', group_id };
      if (this.deps.isViewing(destination)) return;

      void (async () => {
        try {
          const page = await client.command({
            type: 'get_assistant_group_chat',
            payload: { group_id, before_sequence: sequence + 1, limit: 1 },
          });
          if (this.#disposed) return;
          const message = page.payload.messages[0];
          if (!message || message.sequence !== sequence) return;
          if (message.sender.type !== 'assistant') return;
          const group_title = this.deps.groupName(group_id) ?? '助理群聊';
          const sender_name = this.deps.assistantName(message.sender.assistant_id);
          const body = notificationText(chatExcerpt(message) || '收到群聊新消息', 120);
          this.push({
            dedup_key: `assistant-group:${group_id}`,
            mode: 'assistant',
            category: 'assistant_group_message',
            title: group_title,
            summary: sender_name ? `${sender_name}：${body}` : body,
            destination,
          });
        } catch {
          /* 查询失败时忽略。 */
        }
      })();
      return;
    }

    if (event.type === 'assistant_confirmations_changed') {
      const { assistant_id } = event;
      const dedup_key = `assistant:${assistant_id}:confirmations`;
      void (async () => {
        try {
          const result = await client.command({
            type: 'list_assistant_confirmations',
            payload: { assistant_id },
          });
          if (this.#disposed) return;
          const confirmations = result.payload.confirmations;
          if (!confirmations.length) {
            this.dismissByDedupKey(dedup_key);
            return;
          }
          if (this.deps.assistantMuted(assistant_id)) return;
          const destination: ActivityNotificationDestination = { type: 'assistant', assistant_id };
          const title = this.deps.assistantName(assistant_id) ?? '助理';
          this.push({
            dedup_key,
            mode: 'assistant',
            category: 'assistant_confirmation',
            title,
            summary: `有 ${confirmations.length} 项待确认任务`,
            destination,
          });
        } catch {
          /* 查询失败时忽略。 */
        }
      })();
      return;
    }

    // 注：不再把 `assistant_typing`（true -> false）作为兜底完成通知，
    // 避免订阅到期巡检或后台事项整理以 NO_REPLY 静默结束时周期性误触通知。
  }

  #isHiddenSession(session_id: string): boolean {
    if (session_id.startsWith('scheduled_session_')) return true;
    return this.deps.isHiddenSession?.(session_id) === true;
  }

  /**
   * 仅对真正的协作模式会话入队通知，彻底排除助理内部 controller / proxy 会话、定时任务会话与临时副会话。
   */
  #enqueueCollaborationSessionNotification(params: Readonly<{
    scope: string;
    session_id: string;
    dedup_key: string;
    category: ActivityNotificationCategory;
    fallback_summary: string;
    destination: ActivityNotificationDestination;
    built_notification: ReturnType<typeof notificationFromEvent>;
    client: Pick<RuntimeClient, 'command'> | null;
  }>): void {
    const cached = this.deps.sessionSummary(params.scope, params.session_id);
    if (cached) {
      if (!isCollaborationSessionSummary(cached)) return;
      const created = this.push({
        dedup_key: params.dedup_key,
        mode: 'collaboration',
        category: params.category,
        title: cached.title || '协作会话',
        summary: params.fallback_summary,
        destination: params.destination,
      });
      if (created && params.client && params.built_notification) {
        const created_id = created.id;
        void resolveNotificationContent(params.client, params.built_notification).then((resolved) => {
          if (this.#disposed || !resolved) return;
          runInAction(() => {
            const index = this.items.findIndex((item) => item.id === created_id);
            if (index < 0) return;
            const current = this.items[index]!;
            this.items.splice(index, 1, {
              ...current,
              title: resolved.title && resolved.title !== '会话通知' ? resolved.title : current.title,
              summary: resolved.body ? notificationText(resolved.body, 140) : current.summary,
            });
          });
        }).catch(() => undefined);
      }
      return;
    }

    // 投影中尚未缓存该会话时，严禁乐观推入协作通知（助理内部 controller/工作会话都不会进入协作列表）。
    // 先向 Runtime 复核其角色、代理归属以及是否位于协作模式目录中，确认后再入队。
    if (!params.client) return;
    const client = params.client;
    void (async () => {
      try {
        const info = await client.command({ type: 'get_session', payload: { session_id: params.session_id } });
        if (this.#disposed) return;
        const session = info.payload.session;
        if (session.session_id !== params.session_id || !isCollaborationSessionSummary(session)) return;

        // 再用协作列表接口核验该会话属于协作目录（SQL 自动排除 assistant_id IS NOT NULL / contact_id IS NOT NULL / schedule_executions）。
        const catalog = await client.command({
          type: 'list_sessions',
          payload: { filter: 'all', offset: 0, limit: 100, query: session.title || null },
        });
        if (this.#disposed) return;
        const listed = catalog.payload.sessions.find((entry) => entry.session_id === params.session_id);
        if (!listed || !isCollaborationSessionSummary(listed)) return;

        let title = listed.title || session.title || '协作会话';
        let summary = params.fallback_summary;
        if (params.built_notification) {
          const resolved = await resolveNotificationContent(client, params.built_notification).catch(() => null);
          if (this.#disposed) return;
          if (resolved) {
            if (resolved.title && resolved.title !== '会话通知') title = resolved.title;
            if (resolved.body) summary = notificationText(resolved.body, 140);
          }
        }
        this.push({
          dedup_key: params.dedup_key,
          mode: 'collaboration',
          category: params.category,
          title,
          summary,
          destination: params.destination,
        });
      } catch {
        /* 无法确认归属时忽略，避免把助理内部会话误当协作会话推给用户。 */
      }
    })();
  }

  dispose(): void {
    this.#disposed = true;
    this.#agent_notified_ts.clear();
    this.items.clear();
  }
}
