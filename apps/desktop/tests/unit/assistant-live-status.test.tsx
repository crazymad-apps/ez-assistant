import { afterEach, describe, expect, it, vi } from 'vitest';
import { runInAction } from 'mobx';
import { act, cleanup, fireEvent, render, screen } from '@testing-library/react';
import type { AssistantDebugGraph, AssistantListItem } from '@ez-assistant/protocol';
import {
  AssistantStatusStore,
  computeAssistantLiveStatus,
  describeToolActivity,
} from '../../src/features/assistants/AssistantStatus/AssistantStatusStore';
import { AssistantStatusBadge } from '../../src/features/assistants/AssistantStatus';
import { AssistantInfoPanel } from '../../src/features/assistants/AssistantInfoPanel';
import { AssistantChat, AssistantStore } from '../../src/features/assistants/AssistantStore';
import { NavigationStore } from '../../src/stores/NavigationStore';
import type { RootStore } from '../../src/stores/RootStore';
import { RootStoreProvider } from '../../src/stores/RootStoreContext';

afterEach(cleanup);

function sampleAssistant(id = 'a1'): AssistantListItem {
  return {
    assistant_id: id,
    name: 'Vinson',
    avatar_hash: null,
    model_selection: null,
    reasoning_effort: null,
    work_model_selection: null,
    work_reasoning_effort: null,
    work_instructions: '',
    digest_interval_minutes: 0,
    default_channel: { kind: 'builtin' },
    specialist_agents: [],
    capabilities: { deny_shell: false, deny_file_access: false, mcp_allowlist: [], skill_allowlist: [], plugin_allowlist: [] },
    notifications_muted: false,
    last_message: null,
    created_at_ms: 1,
    updated_at_ms: 1,
  };
}

function sampleGraph(sessions: AssistantDebugGraph['sessions'] = []): AssistantDebugGraph {
  return {
    assistant_id: 'a1',
    sessions,
    contacts: [
      {
        contact: {
          contact_id: 'c1',
          channel_id: 'ch1',
          platform: 'feishu',
          display_name: '产品研发群',
          last_message_at_ms: 10,
        },
        reception_mode: 'delegate',
        unsummarized_matter_count: 0,
        pending_confirmation_count: 0,
      },
    ],
    peers: [],
    groups: [],
    schedules: [],
    matters: [],
    workspaces: [],
  };
}

function makeSession(
  id: string,
  kind: 'controller' | 'reception' | 'work',
  title: string,
  overrides: Partial<AssistantDebugGraph['sessions'][number]['summary']> = {},
  contact_id: string | null = null,
): AssistantDebugGraph['sessions'][number] {
  return {
    kind,
    contact_id,
    pending_question_count: 0,
    summary: {
      session_id: id,
      title,
      model_selection: null,
      lifecycle: 'active',
      role: kind === 'controller' ? 'controller' : 'standard',
      current_variant: 'build',
      approval_mode: 'auto',
      active_run_id: null,
      message_count: 1,
      queued_input_count: 0,
      resume_required: false,
      created_at_ms: 1,
      updated_at_ms: 1,
      archived_at_ms: null,
      is_pinned: false,
      title_origin: 'user',
      pending_approval_count: 0,
      active_child_count: 0,
      active_run_status: null,
      ...overrides,
    },
  };
}

describe('Assistant live status & right-panel model switcher', () => {
  it('translates raw tool names into concise human-friendly phrases', () => {
    expect(describeToolActivity('mcp__gmail__list_messages')).toBe('正在检查邮件信息');
    expect(describeToolActivity('read_file')).toBe('正在查阅资料与文件');
    expect(describeToolActivity('run_shell_command')).toBe('正在运行本地检查');
    expect(describeToolActivity('mcp__unknown_custom__do_x')).toBe('正在调用插件获取信息');
  });

  it('derives idle (green), working (yellow), and error (red) states with correct priority', () => {
    const base = {
      online: true,
      chat: { typing: false, error: '', pending: [], messages: [] },
      graph: sampleGraph([]),
      channels: [],
      confirmations: [],
      subscriptions: [
        {
          subscription_id: 'sub1',
          assistant_id: 'a1',
          status: 'enabled' as const,
          endpoint: 'http://localhost',
          pending_count: 0,
          created_at_ms: 1,
          name: 'GitHub 邮件只读通知',
          interval_minutes: 5,
        },
      ],
      active_tools: new Map(),
      session_started_at: new Map(),
      recent_failures: new Map(),
      contact_typing_ids: new Set<string>(),
    };

    // 1. 空闲态（绿点）
    const idle = computeAssistantLiveStatus(base);
    expect(idle.tone).toBe('idle');
    expect(idle.short_text).toBe('空闲');
    expect(idle.summary).toContain('1 个订阅监听中');

    // 2. 单个后台工作会话运行中（黄点 + 真实任务标题）
    const working = computeAssistantLiveStatus({
      ...base,
      graph: sampleGraph([
        makeSession('work_1', 'work', 'GitHub 邮件订阅检查', {
          active_run_id: 'run_1',
          active_run_status: 'running',
        }),
      ]),
    });
    expect(working.tone).toBe('working');
    expect(working.short_text).toBe('正在处理「GitHub 邮件订阅检查」');

    // 3. 多个并行工作任务
    const multi_work = computeAssistantLiveStatus({
      ...base,
      graph: sampleGraph([
        makeSession('work_1', 'work', '邮件监控核查', { active_run_status: 'running' }),
        makeSession('work_2', 'work', '整理本周日报', { active_run_status: 'running' }),
      ]),
    });
    expect(multi_work.tone).toBe('working');
    expect(multi_work.short_text).toBe('正在推进「邮件监控核查」等 2 项任务');

    // 4. 接待外部联系人（黄点 + 联系人/群名）
    const reception = computeAssistantLiveStatus({
      ...base,
      graph: sampleGraph([
        makeSession('reception_1', 'reception', '群接待', { active_run_status: 'running' }, 'c1'),
      ]),
    });
    expect(reception.tone).toBe('working');
    expect(reception.short_text).toBe('正在回复「产品研发群」');

    // 5. 主控正在调用工具（人话说明，不露工具原名）
    const tool_working = computeAssistantLiveStatus({
      ...base,
      chat: { typing: true, error: '', pending: [], messages: [] },
      graph: sampleGraph([
        makeSession('ctrl_1', 'controller', 'Vinson', { active_run_status: 'running' }),
      ]),
      active_tools: new Map([['ctrl_1', { tool_name: 'mcp__gmail__poll', started_at_ms: 100 }]]),
    });
    expect(tool_working.tone).toBe('working');
    expect(tool_working.short_text).toBe('正在检查邮件信息');

    // 6. 异常态优先级高于工作态（红点）
    const err = computeAssistantLiveStatus({
      ...base,
      chat: { typing: true, error: '', pending: [], messages: [] },
      channels: [
        {
          channel_id: 'ch1',
          assistant_id: 'a1',
          platform: 'feishu',
          client_id: 'app-1',
          status: 'credentials_invalid',
          owner: null,
          last_connected_at_ms: null,
          last_disconnected_at_ms: null,
          reception: { enabled: false, mode: 'reply_only', confirm_delegation: false, confirm_delivery: false, permissions: {} as never },
        },
      ],
    });
    expect(err.tone).toBe('error');
    expect(err.short_text).toBe('飞书凭据失效');
  });

  it('tracks live tool events and clears run failures once a new run starts', async () => {
    const graph = sampleGraph([makeSession('ctrl_1', 'controller', 'Vinson')]);
    const mockClient = {
      command: vi.fn(async (req: { type: string }) => {
        if (req.type === 'get_assistant_debug_graph') return { payload: graph };
        if (req.type === 'list_assistant_confirmations') return { payload: { confirmations: [] } };
        if (req.type === 'list_subscriptions') return { payload: { subscriptions: [] } };
        return { payload: {} };
      }),
      assistantChannelCommand: vi.fn(async () => ({ type: 'list' as const, payload: { channels: [] } })),
    };

    const status_store = new AssistantStatusStore(() => mockClient as never);
    status_store.watch('a1');
    await vi.waitFor(() => {
      expect(status_store.graph).toBeTruthy();
    });

    // 工具触发 -> 立即更新 active_tools
    status_store.observe({
      type: 'tool_proposed',
      session_id: 'ctrl_1',
      run_id: 'r1',
      step: 1,
      call_id: 'c1',
      tool_name: 'read_file',
      input: {} as never,
    });
    expect(status_store.active_tools.get('ctrl_1')?.tool_name).toBe('read_file');

    // 执行失败 -> 记录失败，清掉工具态
    status_store.observe({
      type: 'run_finished',
      session_id: 'ctrl_1',
      run_id: 'r1',
      status: 'failed',
      error: { code: 'model_execution_failed', message: 'Upstream 502' } as never,
    });
    expect(status_store.active_tools.size).toBe(0);
    expect(status_store.recent_failures.get('ctrl_1')?.code).toBe('model_execution_failed');

    // 新一轮启动 -> 自动消红
    status_store.observe({
      type: 'run_started',
      session_id: 'ctrl_1',
      run_id: 'r2',
    } as never);
    expect(status_store.recent_failures.size).toBe(0);
    status_store.dispose();
  });

  it('renders AssistantStatusBadge with hover popover and routes change_model action to right-panel model picker', async () => {
    const nav = new NavigationStore();
    const store = new AssistantStore(nav, vi.fn());
    const item = sampleAssistant('a1');
    const chat = store.chat('a1');
    runInAction(() => {
      chat.messages = [
        {
          message_id: 'm1',
          sequence: 1,
          sender: 'owner',
          parts: [{ type: 'text', text: '帮我查邮件' }],
          reply_to_message_id: null,
          created_at_ms: 100,
          owner_status: 'failed',
        } as never,
      ];
    });

    const command = vi.fn(async (req: { type: string }) => {
      if (req.type === 'get_assistant_debug_graph') return { payload: sampleGraph([]) };
      if (req.type === 'list_assistant_confirmations') return { payload: { confirmations: [] } };
      if (req.type === 'list_subscriptions') return { payload: { subscriptions: [] } };
      if (req.type === 'list_assistant_chat_files') return { payload: { files: [], next_cursor: null } };
      if (req.type === 'list_schedules') return { payload: { schedules: [] } };
      if (req.type === 'list_assistant_contacts') return { payload: { contacts: [] } };
      if (req.type === 'list_assistant_memory_requests') return { payload: { requests: [] } };
      if (req.type === 'get_model_configuration') {
        return { payload: { parameters: { reasoning: 'unsupported' } } };
      }
      return { payload: {} };
    });
    const assistantChannelCommand = vi.fn(async () => ({ type: 'list' as const, payload: { channels: [] } }));
    runInAction(() => {
      store.client = { command, assistantChannelCommand } as never;
      store.items = [item];
    });

    const root = {
      assistants: store,
      settings: {},
      device_gateway: { snapshot: { devices: [] }, load: vi.fn(async () => undefined) },
      local_connection: { state: 'connected' },
      local_projection: {
        application: {
          providers: [],
          model_settings: {
            default_model: { source: 'local', provider_instance_id: 'p1', model_id: 'gpt-6.1-sol' },
          },
        },
      },
      retryLocalConnection: vi.fn(),
      showInteractionError: vi.fn(),
    } as unknown as RootStore;

    const { unmount } = render(
      <RootStoreProvider store={root}>
        <AssistantStatusBadge assistant_id="a1" />
        <AssistantInfoPanel item={item} mode="inline" />
      </RootStoreProvider>,
    );

    // 1. 顶栏状态显示红点 + 异常说明
    const statusTrigger = screen.getByRole('button', { name: /助理状态：出现异常，来信处理失败/ });
    expect(statusTrigger.getAttribute('data-assistant-status-tone')).toBe('error');

    // 2. 右侧栏模型位置直接显示可点击的模型切换按钮
    const modelTrigger = screen.getByRole('button', { name: '聊天模型' });
    expect(modelTrigger).toHaveTextContent('跟随默认（gpt-6.1-sol）');

    // 3. 悬停状态灯展开轻量详情，点击「更换模型」自动打开右侧面板模型选择器
    fireEvent.mouseEnter(statusTrigger);
    expect(screen.getByRole('dialog', { name: '助理实时状态' })).toBeTruthy();
    await act(async () => {
      fireEvent.click(screen.getByRole('button', { name: '更换模型' }));
    });
    expect(store.panel_open).toBe(true);
    expect(await screen.findByRole('menu')).toBeInTheDocument();

    // 确认未使用未加载 chat 类型问题
    expect(chat).toBeInstanceOf(AssistantChat);
    unmount();
    store.dispose();
  });
});
