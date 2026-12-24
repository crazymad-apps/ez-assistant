import { action, makeObservable, observable, observableRef, runInAction } from 'mobx';
import type {
  AssistantChannelSnapshot,
  AssistantConfirmationSnapshot,
  AssistantDebugGraph,
  AssistantDebugSession,
  AssistantDebugSessionKind,
  RuntimeErrorInfo,
  RuntimeEvent,
  SubscriptionSnapshot,
} from '@ez-assistant/protocol';
import type { RuntimeClient } from '../../../runtime-client/RuntimeClient';
import { platformName } from '../AssistantInfoPanel/ChannelsSection/display';
import type { AssistantChat } from '../AssistantStore';

const REFRESH_INTERVAL_MS = 900;

export type AssistantStatusTone = 'idle' | 'working' | 'error';

export type AssistantStatusActionKind = 'reconnect' | 'change_model' | 'open_panel' | 'refresh_chat' | 'dismiss_error';

export type AssistantStatusDetailItem = Readonly<{
  id: string;
  tone: AssistantStatusTone;
  title: string;
  description?: string;
  started_at_ms?: number;
  action?: Readonly<{ kind: AssistantStatusActionKind; label: string }>;
}>;

export type AssistantLiveStatus = Readonly<{
  tone: AssistantStatusTone;
  /** 顶栏单行展示的简短说明（空闲 / 正在做什么 / 简短故障原因）。 */
  short_text: string;
  /** 无障碍与悬停提示标题。 */
  headline: string;
  /** 悬停轻量面板中的补充摘要。 */
  summary: string;
  /** 悬停轻量面板中的结构化条目列表。 */
  items: readonly AssistantStatusDetailItem[];
}>;

export type ActiveToolActivity = Readonly<{
  tool_name: string;
  started_at_ms: number;
}>;

export type SessionFailureRecord = Readonly<{
  session_id: string;
  session_title: string;
  kind: AssistantDebugSessionKind;
  code?: string;
  message: string;
  at_ms: number;
}>;

type StatusComputeInput = Readonly<{
  online: boolean;
  chat: Pick<AssistantChat, 'typing' | 'error' | 'pending' | 'messages'> | null;
  graph: AssistantDebugGraph | null;
  channels: readonly AssistantChannelSnapshot[];
  confirmations: readonly AssistantConfirmationSnapshot[];
  subscriptions: readonly SubscriptionSnapshot[];
  active_tools: ReadonlyMap<string, ActiveToolActivity>;
  session_started_at: ReadonlyMap<string, number>;
  recent_failures: ReadonlyMap<string, SessionFailureRecord>;
  contact_typing_ids: ReadonlySet<string>;
}>;

function truncateText(text: string, max_chars: number): string {
  const normalized = text.replace(/\s+/g, ' ').trim();
  if (normalized.length <= max_chars) return normalized;
  return `${normalized.slice(0, Math.max(1, max_chars - 1)).trimEnd()}…`;
}

function isGenericSessionTitle(title: string): boolean {
  const trimmed = title.trim();
  if (!trimmed) return true;
  return /^(新会话|工作会话|默认会话|未命名会话|New Session|Untitled)$/i.test(trimmed);
}

function isRunningSession(session: AssistantDebugSession): boolean {
  const s = session.summary;
  if (s.lifecycle !== 'active') return false;
  return (
    s.active_run_status === 'running' ||
    s.active_run_status === 'accepted' ||
    s.active_run_status === 'cancelling' ||
    s.active_run_id !== null ||
    s.active_child_count > 0
  );
}

/**
 * 将底层工具名翻译为人类可读的简短中文动作，绝不向用户暴露代码/MCP 原始标识。
 */
export function describeToolActivity(tool_name: string): string {
  const lower = tool_name.toLowerCase();
  if (lower === 'notify_user') return '正在发送主动提醒';
  if (/gmail|imap|smtp|email|mail/.test(lower)) return '正在检查邮件信息';
  if (/github|pull_request|issue|repo|commit/.test(lower)) return '正在处理 GitHub 信息';
  if (/feishu|lark/.test(lower)) return '正在处理飞书消息';
  if (/dingtalk|ding/.test(lower)) return '正在处理钉钉消息';
  if (/whatsapp|wechat|telegram|slack/.test(lower)) return '正在同步外部消息';
  if (/schedule|cron|timer|remind/.test(lower)) return '正在处理定时计划';
  if (/subscrib|monitor|watch|webhook/.test(lower)) return '正在核查订阅监控';
  if (/memory|knowledge|weknora|kb_|recall|note/.test(lower)) return '正在检索历史记忆';
  if (/weather|forecast/.test(lower)) return '正在查询天气信息';
  if (/hibrush|image|draw|render|cad|step|3d/.test(lower)) return '正在生成与处理素材';
  if (/web|search|fetch|http|browser|crawl|url/.test(lower)) return '正在联网检索信息';
  if (/delegate|dispatch|work_session|spawn|subagent|agent|contact|group|notify|send_/.test(lower)) {
    return '正在协调并推进任务';
  }
  if (/write|edit|patch|create_file|replace|save|delete_file/.test(lower)) return '正在整理并写入文件';
  if (/read|grep|glob|find|list_dir|cat|view|inspect|stat/.test(lower)) return '正在查阅资料与文件';
  if (/shell|bash|exec|terminal|command|run_/.test(lower)) return '正在运行本地检查';
  if (lower.startsWith('mcp') || lower.includes('__') || lower.includes('plugin')) {
    return '正在调用插件获取信息';
  }
  return '正在调用工具处理中';
}

function summarizeRunError(error: RuntimeErrorInfo | null | undefined): { short: string; detail: string; is_model: boolean } {
  const code = error?.code ?? '';
  const raw = error?.message?.trim() ?? '';
  if (
    code === 'model_execution_failed' ||
    code === 'model_unavailable' ||
    code === 'model_not_found' ||
    code === 'model_build_failed'
  ) {
    return {
      short: '模型调用失败',
      detail: raw || '当前模型调用失败，可前往右侧面板切换模型后重试。',
      is_model: true,
    };
  }
  if (code === 'timeout') {
    return {
      short: '任务执行超时',
      detail: raw || '执行时间过长已中断，可稍后重试。',
      is_model: false,
    };
  }
  if (code === 'context_compaction_failed') {
    return {
      short: '上下文整理失败',
      detail: raw || '会话上下文过长且压缩失败，建议切换更大上下文模型。',
      is_model: true,
    };
  }
  if (code === 'mcp_server_unavailable' || code === 'plugin_package_unavailable') {
    return {
      short: '插件服务不可用',
      detail: raw || '依赖的插件或工具服务暂时不可用。',
      is_model: false,
    };
  }
  return {
    short: '任务执行失败',
    detail: raw || '最近一轮执行出现异常，请检查对话记录或重试。',
    is_model: false,
  };
}

function eventSessionId(event: RuntimeEvent): string | null {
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
    case 'tool_proposed':
    case 'tool_started':
    case 'tool_completed':
      return event.session_id;
    default:
      return null;
  }
}

/**
 * 纯函数推导当前助理的实时状态（红 > 黄 > 绿）及人类可读的工作说明。
 */
export function computeAssistantLiveStatus(input: StatusComputeInput): AssistantLiveStatus {
  const {
    online,
    chat,
    graph,
    channels,
    confirmations,
    subscriptions,
    active_tools,
    session_started_at,
    recent_failures,
    contact_typing_ids,
  } = input;

  const sessions = graph?.sessions ?? [];
  const contacts_by_id = new Map(
    (graph?.contacts ?? []).map((entry) => [entry.contact.contact_id, entry.contact.display_name]),
  );

  // ---------- 1. 错误/异常态（红点，最高优先级） ----------
  const issues: AssistantStatusDetailItem[] = [];

  if (!online) {
    issues.push({
      id: 'offline',
      tone: 'error',
      title: '连接已断开',
      description: '与本地 Runtime 断开连接，暂时无法同步消息或执行任务。',
      action: { kind: 'reconnect', label: '重新连接' },
    });
  }

  const failed_pending = chat?.pending.find((item) => Boolean(item.error));
  if (failed_pending) {
    issues.push({
      id: 'pending-send-failed',
      tone: 'error',
      title: '消息发送失败',
      description: failed_pending.error || '部分消息尚未送达，可在聊天底部点击重试。',
    });
  }

  // 检查最近一条消息是否为主人来信处理失败（若助理正在打字或之后已有助理新回复则忽略）
  const latest_message = chat?.messages.at(-1);
  if (latest_message && latest_message.sender === 'owner' && latest_message.owner_status === 'failed' && !chat?.typing) {
    issues.push({
      id: 'owner-message-failed',
      tone: 'error',
      title: '来信处理失败',
      description: '当前模型暂时无法处理你的上一条消息，建议切换模型后重试。',
      action: { kind: 'change_model', label: '更换模型' },
    });
  }

  if (chat?.error) {
    issues.push({
      id: 'chat-sync-error',
      tone: 'error',
      title: '消息同步异常',
      description: chat.error,
      action: { kind: 'refresh_chat', label: '重新同步' },
    });
  }

  for (const failure of recent_failures.values()) {
    const is_model =
      failure.code === 'model_execution_failed' ||
      failure.code === 'model_unavailable' ||
      failure.code === 'model_not_found' ||
      failure.code === 'model_build_failed' ||
      failure.code === 'context_compaction_failed';
    const short_title =
      failure.code === 'timeout'
        ? '任务执行超时'
        : is_model
          ? '模型调用失败'
          : failure.code === 'mcp_server_unavailable' || failure.code === 'plugin_package_unavailable'
            ? '插件服务不可用'
            : '任务执行失败';
    const scope_prefix =
      failure.kind === 'work' && !isGenericSessionTitle(failure.session_title)
        ? `「${truncateText(failure.session_title, 18)}」：`
        : '';
    issues.push({
      id: `run-failed:${failure.session_id}`,
      tone: 'error',
      title: short_title,
      description: `${scope_prefix}${failure.message}`,
      action: is_model
        ? { kind: 'change_model', label: '更换模型' }
        : { kind: 'dismiss_error', label: '知道了' },
    });
  }

  for (const channel of channels) {
    if (channel.status === 'credentials_invalid' || channel.status === 'network_error') {
      const name = platformName[channel.platform];
      const is_cred = channel.status === 'credentials_invalid';
      issues.push({
        id: `channel:${channel.channel_id}`,
        tone: 'error',
        title: is_cred ? `${name}凭据失效` : `${name}连接异常`,
        description: is_cred
          ? `${name}机器人鉴权失效，需要前往右侧面板重新配置。`
          : `${name}渠道网络异常，外部消息可能延迟或中断。`,
        action: { kind: 'open_panel', label: '查看渠道' },
      });
    }
  }

  const compaction_session = sessions.find(
    (s) => s.summary.lifecycle === 'active' && s.summary.active_run_status === 'compaction_required',
  );
  if (compaction_session) {
    issues.push({
      id: `compaction:${compaction_session.summary.session_id}`,
      tone: 'error',
      title: '上下文达到上限',
      description: '当前任务上下文过长，需要整理或更换更大上下文模型。',
      action: { kind: 'change_model', label: '更换模型' },
    });
  }

  if (issues.length > 0) {
    const primary = issues[0];
    const short_text = issues.length > 1 ? `${primary.title}等 ${issues.length} 项异常` : primary.title;
    return {
      tone: 'error',
      short_text,
      headline: '出现异常',
      summary: issues.length > 1 ? `检测到 ${issues.length} 项需要处理的问题` : primary.description ?? primary.title,
      items: issues,
    };
  }

  // ---------- 2. 正在工作态（黄点，按语义具体度分层） ----------
  const running_works = sessions.filter((s) => s.kind === 'work' && isRunningSession(s));
  const running_receptions = sessions.filter((s) => s.kind === 'reception' && isRunningSession(s));
  const running_controllers = sessions.filter((s) => s.kind === 'controller' && isRunningSession(s));
  const approval_sessions = sessions.filter(
    (s) => s.summary.lifecycle === 'active' && (s.summary.pending_approval_count > 0 || (s.pending_question_count ?? 0) > 0),
  );

  const activities: AssistantStatusDetailItem[] = [];

  for (const work of running_works) {
    const tool = active_tools.get(work.summary.session_id);
    const has_title = !isGenericSessionTitle(work.summary.title);
    const title = has_title ? truncateText(work.summary.title, 24) : '后台工作任务';
    const description = tool
      ? describeToolActivity(tool.tool_name)
      : work.summary.active_child_count > 0
        ? `正在并行推进 ${work.summary.active_child_count} 个子步骤`
        : '后台任务正在执行中';
    activities.push({
      id: `work:${work.summary.session_id}`,
      tone: 'working',
      title,
      description,
      started_at_ms: session_started_at.get(work.summary.session_id),
    });
  }

  const seen_reception_contacts = new Set<string>();
  for (const rec of running_receptions) {
    const contact_name = rec.contact_id ? contacts_by_id.get(rec.contact_id) : undefined;
    if (rec.contact_id) seen_reception_contacts.add(rec.contact_id);
    const tool = active_tools.get(rec.summary.session_id);
    activities.push({
      id: `reception:${rec.summary.session_id}`,
      tone: 'working',
      title: contact_name ? `接待「${truncateText(contact_name, 16)}」` : '接待外部联系人',
      description: tool ? describeToolActivity(tool.tool_name) : '正在处理外部来信与回复',
      started_at_ms: session_started_at.get(rec.summary.session_id),
    });
  }
  for (const contact_id of contact_typing_ids) {
    if (seen_reception_contacts.has(contact_id)) continue;
    const contact_name = contacts_by_id.get(contact_id);
    activities.push({
      id: `reception-typing:${contact_id}`,
      tone: 'working',
      title: contact_name ? `接待「${truncateText(contact_name, 16)}」` : '接待外部联系人',
      description: '正在整理并回复外部消息',
    });
  }

  const controller_busy = running_controllers.length > 0 || Boolean(chat?.typing);
  if (controller_busy) {
    const controller_session = running_controllers[0];
    const controller_tool = controller_session ? active_tools.get(controller_session.summary.session_id) : undefined;
    activities.push({
      id: `controller:${controller_session?.summary.session_id ?? 'active'}`,
      tone: 'working',
      title: '主对话回复中',
      description: controller_tool ? describeToolActivity(controller_tool.tool_name) : '正在思考并组织回复内容',
      started_at_ms: controller_session ? session_started_at.get(controller_session.summary.session_id) : undefined,
    });
  }

  if (confirmations.length > 0) {
    const first = confirmations[0];
    activities.push({
      id: 'confirmations',
      tone: 'working',
      title: confirmations.length === 1 ? `等待确认：${truncateText(first.contact_name, 14)}` : `有 ${confirmations.length} 项待你确认`,
      description: '请在聊天区上方确认放行或回复后继续执行。',
    });
  } else if (approval_sessions.length > 0) {
    activities.push({
      id: 'approvals',
      tone: 'working',
      title: '等待审批或补充信息',
      description: `有 ${approval_sessions.length} 项后台工作正在等待授权或回复。`,
    });
  }

  if (activities.length > 0) {
    let short_text = '正在处理中…';
    if (running_works.length > 0) {
      const first_work = running_works[0];
      const first_tool = active_tools.get(first_work.summary.session_id);
      const has_title = !isGenericSessionTitle(first_work.summary.title);
      if (running_works.length === 1) {
        short_text = has_title
          ? `正在处理「${truncateText(first_work.summary.title, 14)}」`
          : first_tool
            ? describeToolActivity(first_tool.tool_name)
            : '正在执行后台任务…';
      } else {
        short_text = has_title
          ? `正在推进「${truncateText(first_work.summary.title, 10)}」等 ${running_works.length} 项任务`
          : `正在并行推进 ${running_works.length} 项任务`;
      }
    } else if (running_receptions.length > 0 || contact_typing_ids.size > 0) {
      const first_contact_id = running_receptions[0]?.contact_id ?? [...contact_typing_ids][0];
      const contact_name = first_contact_id ? contacts_by_id.get(first_contact_id) : undefined;
      short_text = contact_name ? `正在回复「${truncateText(contact_name, 12)}」` : '正在处理外部联系人消息';
    } else if (controller_busy) {
      const controller_session = running_controllers[0];
      const controller_tool = controller_session ? active_tools.get(controller_session.summary.session_id) : undefined;
      short_text = controller_tool ? describeToolActivity(controller_tool.tool_name) : '正在思考并回复…';
    } else if (confirmations.length > 0) {
      short_text = confirmations.length === 1 ? '等待你的确认' : `等待确认 ${confirmations.length} 项事项`;
    } else if (approval_sessions.length > 0) {
      short_text = '等待审批或回复';
    }

    return {
      tone: 'working',
      short_text,
      headline: '正在工作',
      summary: activities.length > 1 ? `当前有 ${activities.length} 项活跃进展` : activities[0].description ?? short_text,
      items: activities,
    };
  }

  // ---------- 3. 空闲态（绿点） ----------
  const active_subs = subscriptions.filter((sub) => sub.status === 'enabled').length;
  const active_schedules = (graph?.schedules ?? []).filter((s) => !s.deleting && s.settings.enabled).length;
  const connected_channels = channels.filter((ch) => ch.status === 'connected');
  const idle_hints: string[] = [];
  if (active_subs > 0) idle_hints.push(`${active_subs} 个订阅监听中`);
  if (active_schedules > 0) idle_hints.push(`${active_schedules} 个定时计划`);
  if (connected_channels.length > 0) {
    idle_hints.push(`${connected_channels.map((ch) => platformName[ch.platform]).join('、')}已在线`);
  }

  return {
    tone: 'idle',
    short_text: '空闲',
    headline: '当前空闲',
    summary: idle_hints.length > 0 ? idle_hints.join(' · ') : '当前没有进行中的任务，随时可以交代新工作。',
    items: [],
  };
}

/**
 * 助理实时工作状态投影 Store：
 * 面向当前打开的助理，结合图谱、渠道、待确认与实时流式事件推导三态（空闲 / 工作中 / 异常）与人类可读工作说明。
 */
export class AssistantStatusStore {
  assistant_id: string | null = null;
  graph: AssistantDebugGraph | null = null;
  channels: AssistantChannelSnapshot[] = [];
  confirmations: AssistantConfirmationSnapshot[] = [];
  subscriptions: SubscriptionSnapshot[] = [];
  active_tools: ReadonlyMap<string, ActiveToolActivity> = new Map();
  session_started_at: ReadonlyMap<string, number> = new Map();
  recent_failures: ReadonlyMap<string, SessionFailureRecord> = new Map();
  contact_typing_ids: ReadonlySet<string> = new Set();

  #read = 0;
  #timer: number | null = null;
  #last_read_at = 0;

  constructor(private readonly client: () => RuntimeClient | null) {
    makeObservable<AssistantStatusStore>(this, {
      assistant_id: observable,
      graph: observableRef,
      channels: observableRef,
      confirmations: observableRef,
      subscriptions: observableRef,
      active_tools: observableRef,
      session_started_at: observableRef,
      recent_failures: observableRef,
      contact_typing_ids: observableRef,
      watch: action,
      clear: action,
      dismissFailures: action,
    });
  }

  /** 开始观察指定助理的实时运行态；切换助理时自动重置并拉取一次。 */
  watch(assistant_id: string | null): void {
    if (this.assistant_id === assistant_id) {
      if (assistant_id && !this.graph) void this.refresh();
      return;
    }
    this.clear();
    if (!assistant_id) return;
    this.assistant_id = assistant_id;
    void this.refresh();
  }

  clear(): void {
    this.#read += 1;
    this.#cancelTimer();
    this.assistant_id = null;
    this.graph = null;
    this.channels = [];
    this.confirmations = [];
    this.subscriptions = [];
    this.active_tools = new Map();
    this.session_started_at = new Map();
    this.recent_failures = new Map();
    this.contact_typing_ids = new Set();
  }

  dismissFailures(): void {
    if (this.recent_failures.size === 0) return;
    this.recent_failures = new Map();
  }

  async refresh(): Promise<void> {
    const client = this.client();
    const assistant_id = this.assistant_id;
    if (!client || !assistant_id) return;
    const token = ++this.#read;
    this.#last_read_at = Date.now();
    const [graph_res, channels_res, confirmations_res, subscriptions_res] = await Promise.allSettled([
      client.command({ type: 'get_assistant_debug_graph', payload: { assistant_id } }),
      client.assistantChannelCommand({ type: 'list', payload: { assistant_id } }),
      client.command({ type: 'list_assistant_confirmations', payload: { assistant_id } }),
      client.command({ type: 'list_subscriptions', payload: { assistant_id } }),
    ]);
    if (token !== this.#read || this.client() !== client || this.assistant_id !== assistant_id) return;
    runInAction(() => {
      if (graph_res.status === 'fulfilled') {
        this.graph = graph_res.value.payload;
        // 清理已停止会话的残留工具态
        const running_ids = new Set(
          this.graph.sessions.filter(isRunningSession).map((session) => session.summary.session_id),
        );
        if (this.active_tools.size > 0) {
          const next_tools = new Map(this.active_tools);
          let changed = false;
          for (const session_id of next_tools.keys()) {
            if (!running_ids.has(session_id)) {
              next_tools.delete(session_id);
              changed = true;
            }
          }
          if (changed) this.active_tools = next_tools;
        }
      }
      if (channels_res.status === 'fulfilled' && channels_res.value.type === 'list') {
        this.channels = channels_res.value.payload.channels;
      }
      if (confirmations_res.status === 'fulfilled') {
        this.confirmations = confirmations_res.value.payload.confirmations;
      }
      if (subscriptions_res.status === 'fulfilled') {
        this.subscriptions = subscriptions_res.value.payload.subscriptions;
      }
    });
  }

  observe(event: RuntimeEvent): void {
    const assistant_id = this.assistant_id;
    if (!assistant_id) return;

    if (event.type === 'assistant_typing' && event.assistant_id === assistant_id) {
      if (event.contact_id) {
        const next = new Set(this.contact_typing_ids);
        if (event.typing) next.add(event.contact_id);
        else next.delete(event.contact_id);
        runInAction(() => {
          this.contact_typing_ids = next;
        });
      } else if (event.typing) {
        // 主控重新开始回复，清除旧的失败红点
        this.#clearControllerFailures();
      }
      this.#scheduleRefresh();
      return;
    }

    if (
      event.type === 'assistant_changed' ||
      event.type === 'assistant_chat_changed' ||
      event.type === 'assistant_contacts_changed' ||
      event.type === 'assistant_confirmations_changed' ||
      event.type === 'assistant_channels_changed' ||
      event.type === 'subscriptions_changed'
    ) {
      if (event.assistant_id === assistant_id) {
        this.#scheduleRefresh();
      }
      return;
    }

    if (event.type === 'assistant_deleted' && event.assistant_id === assistant_id) {
      this.clear();
      return;
    }

    const session_id = eventSessionId(event);
    if (!session_id) return;
    const owned = this.#findOwnedSession(session_id);
    const maybe_new_assistant_session = session_id.startsWith('work_') || session_id.startsWith('reception_');
    if (!owned && !maybe_new_assistant_session) return;

    if (event.type === 'tool_proposed') {
      if (!owned) {
        this.#scheduleRefresh();
        return;
      }
      runInAction(() => {
        const next = new Map(this.active_tools);
        next.set(session_id, { tool_name: event.tool_name, started_at_ms: Date.now() });
        this.active_tools = next;
      });
      return;
    }

    if (event.type === 'tool_completed') {
      if (this.active_tools.has(session_id)) {
        runInAction(() => {
          const next = new Map(this.active_tools);
          next.delete(session_id);
          this.active_tools = next;
        });
      }
      return;
    }

    if (event.type === 'run_started') {
      runInAction(() => {
        const next_starts = new Map(this.session_started_at);
        next_starts.set(session_id, Date.now());
        this.session_started_at = next_starts;
        if (this.recent_failures.has(session_id)) {
          const next_failures = new Map(this.recent_failures);
          next_failures.delete(session_id);
          this.recent_failures = next_failures;
        }
      });
      this.#scheduleRefresh();
      return;
    }

    if (event.type === 'run_finished') {
      runInAction(() => {
        if (this.active_tools.has(session_id)) {
          const next_tools = new Map(this.active_tools);
          next_tools.delete(session_id);
          this.active_tools = next_tools;
        }
        if (this.session_started_at.has(session_id)) {
          const next_starts = new Map(this.session_started_at);
          next_starts.delete(session_id);
          this.session_started_at = next_starts;
        }
        if (owned) {
          if (event.status === 'failed') {
            const parsed = summarizeRunError(event.error);
            const next_failures = new Map(this.recent_failures);
            next_failures.set(session_id, {
              session_id,
              session_title: owned.summary.title,
              kind: owned.kind,
              code: event.error?.code,
              message: parsed.detail,
              at_ms: Date.now(),
            });
            this.recent_failures = next_failures;
          } else if (event.status === 'completed' && this.recent_failures.has(session_id)) {
            const next_failures = new Map(this.recent_failures);
            next_failures.delete(session_id);
            this.recent_failures = next_failures;
          }
        }
      });
      this.#scheduleRefresh();
      return;
    }

    this.#scheduleRefresh();
  }

  #findOwnedSession(session_id: string): AssistantDebugSession | undefined {
    return this.graph?.sessions.find((session) => session.summary.session_id === session_id);
  }

  #clearControllerFailures(): void {
    if (this.recent_failures.size === 0) return;
    let changed = false;
    const next = new Map(this.recent_failures);
    for (const [key, item] of next) {
      if (item.kind === 'controller') {
        next.delete(key);
        changed = true;
      }
    }
    if (changed) {
      runInAction(() => {
        this.recent_failures = next;
      });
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
    if (this.#timer !== null) {
      window.clearTimeout(this.#timer);
      this.#timer = null;
    }
  }

  dispose(): void {
    this.clear();
  }
}
