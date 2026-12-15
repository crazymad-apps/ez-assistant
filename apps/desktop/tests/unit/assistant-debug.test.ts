import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AssistantDebugGraph, AssistantDebugSession, RuntimeCommand, SessionSummary } from '@ez-assistant/protocol';
import { AssistantStore } from '../../src/features/assistants/AssistantStore';
import { buildGraphLayout } from '../../src/features/assistants/AssistantDebug/graphLayout';
import { fitViewport, zoomAt } from '../../src/features/assistants/AssistantDebug/DebugGraph';
import { NavigationStore } from '../../src/stores/NavigationStore';
import { RuntimeClientError, type RuntimeClient } from '../../src/runtime-client/RuntimeClient';

function summary(session_id: string, lifecycle: 'active' | 'archived' = 'active'): SessionSummary {
  return {
    session_id,
    title: session_id,
    model_selection: null,
    lifecycle,
    role: session_id.startsWith('work_') ? 'standard' : 'controller',
    current_variant: 'default',
    approval_mode: 'default',
    active_run_id: null,
    message_count: 0,
    queued_input_count: 0,
    resume_required: false,
    created_at_ms: 1,
    updated_at_ms: 1,
    archived_at_ms: null,
    is_pinned: false,
    title_origin: 'manual',
    pending_approval_count: 0,
    active_child_count: 0,
    active_run_status: null,
  } as unknown as SessionSummary;
}

function session(
  kind: AssistantDebugSession['kind'],
  id: string,
  contact_id: string | null = null,
  lifecycle: 'active' | 'archived' = 'active',
): AssistantDebugSession {
  return { kind, contact_id, summary: summary(id, lifecycle), pending_question_count: 0 };
}

function graph(): AssistantDebugGraph {
  return {
    assistant_id: 'A',
    sessions: [
      session('controller', 'ctl_A'),
      session('reception', 'reception_1', 'C1'),
      session('work', 'work_owner'),
      session('work', 'work_contact', 'C1'),
      session('work', 'work_old', null, 'archived'),
    ],
    contacts: [
      {
        contact: {
          contact_id: 'C1',
          channel_id: 'ch',
          platform: 'dingtalk',
          display_name: '张三',
          last_message_at_ms: 1,
          group_reception: null,
        },
        reception_mode: 'delegate',
        unsummarized_matter_count: 2,
        pending_confirmation_count: 0,
      },
    ],
    peers: [
      {
        assistant_id: 'B',
        requests_sent: 3,
        requests_received: 1,
        replies_sent: 1,
        replies_received: 2,
        last_exchanged_at_ms: 5,
        paused_chain_count: 1,
      },
    ],
    groups: [],
    schedules: [],
    matters: [],
  } as unknown as AssistantDebugGraph;
}

afterEach(() => {
  vi.useRealTimers();
});

describe('助理调试图谱布局', () => {
  it('工作会话按归属连线，归档默认收起', () => {
    const layout = buildGraphLayout(graph(), false);
    expect(layout.columns.map((column) => column.map((node) => node.key))).toEqual([
      ['peer:B'],
      ['controller'],
      ['contact:C1'],
      ['session:work_owner', 'session:work_contact'],
    ]);
    expect(layout.archived_work_count).toBe(1);
    const edges = new Map(layout.edges.map((edge) => [edge.to, edge]));
    expect(edges.get('session:work_owner')?.from).toBe('controller');
    expect(edges.get('session:work_contact')?.from).toBe('contact:C1');
    expect(edges.get('contact:C1')).toMatchObject({ label: '事项 2', drawer: { kind: 'matters', contact_id: 'C1' } });
    const peer = layout.edges.find((edge) => edge.from === 'peer:B');
    expect(peer).toMatchObject({ label: '请求 3/1 · 答复 1/2', paused: true, drawer: { kind: 'exchanges', peer_id: 'B' } });
    expect(buildGraphLayout(graph(), true).columns[3]).toHaveLength(3);
  });
});

describe('助理调试页', () => {
  function storeWith(reads: string[]) {
    const store = new AssistantStore(new NavigationStore(), () => {});
    const command = async (cmd: RuntimeCommand) => {
      if (cmd.type === 'get_assistant_debug_graph') {
        reads.push(cmd.payload.assistant_id);
        return { payload: { ...graph(), assistant_id: cmd.payload.assistant_id } };
      }
      return { payload: { assistants: [] } };
    };
    store.client = { command } as unknown as RuntimeClient;
    store.debug_switch.setEnabled(true, false);
    return store;
  }

  it('开关关闭时不能打开；打开后切换助理跟随，进入群聊时关闭', async () => {
    const reads: string[] = [];
    const store = storeWith(reads);
    store.select('A');
    store.debug_switch.setEnabled(false, false);
    store.openDebug();
    expect(store.debug_open).toBe(false);
    store.debug_switch.setEnabled(true, false);
    store.openDebug();
    expect(store.debug_open).toBe(true);
    store.select('B');
    await vi.waitFor(() => expect(store.debug.graph?.assistant_id).toBe('B'));
    expect(store.debug_open).toBe(true);
    store.selectGroup('G');
    expect([store.debug_open, store.debug.assistant_id]).toEqual([false, null]);
  });

  it('相关事件合并后至少隔一秒重读，无关事件与流式增量忽略', async () => {
    vi.useFakeTimers();
    const reads: string[] = [];
    const store = storeWith(reads);
    store.select('A');
    store.openDebug();
    await vi.waitFor(() => expect(store.debug.graph).not.toBeNull());
    reads.length = 0;
    store.observe({ type: 'run_started', session_id: 'work_new', run_id: 'r' } as never);
    store.observe({ type: 'session_changed', session_id: 'ctl_A' });
    store.observe({ type: 'session_changed', session_id: 'plain' });
    store.observe({ type: 'text_delta', session_id: 'ctl_A' } as never);
    expect(reads).toEqual([]);
    await vi.advanceTimersByTimeAsync(1000);
    expect(reads).toEqual(['A']);
  });
});

describe('助理调试会话详情', () => {
  function view(generation = 1) {
    return {
      session: summary('ctl_A'),
      conversation_generation: generation,
      active_run: null,
      queue: { revision: 1, state: 'idle', items: [] },
      approvals: { revision: 1, items: [], resolving_approval_id: null },
      conversation: {
        owner: { type: 'main_session', session_id: 'ctl_A' },
        generation,
        items: [{ type: 'internal_context', message_id: 'latest', parts: [] }],
        previous_cursor: null,
        has_more: false,
      },
    };
  }

  function detailWith(command: (cmd: RuntimeCommand) => Promise<unknown>) {
    const store = new AssistantStore(new NavigationStore(), () => {});
    store.client = { command } as unknown as RuntimeClient;
    return store.debug;
  }

  it('定位不到送达消息时退回最新页并说明；定位时默认显示内部内容', async () => {
    const debug = detailWith(async (cmd) => {
      if (cmd.type !== 'assistant_debug_read') throw new Error('unexpected ' + cmd.type);
      if (cmd.payload.type === 'session_view')
        return { payload: { type: 'session_view', payload: { snapshot: { value: view(), observed_sequence: 1 } } } };
      throw new RuntimeClientError('not_found', '消息不存在');
    });
    debug.openSession('ctl_A', 'gone');
    const detail = debug.detail!;
    expect(detail.show_internal).toBe(true);
    await vi.waitFor(() => expect(detail.current).not.toBeNull());
    expect(detail.items.map((item) => item.message_id)).toEqual(['latest']);
    expect(detail.anchor_message_id).toBeNull();
    expect(detail.anchor_notice).toContain('没有找到送达的那条消息');
  });

  it('清空带当前代次；会话不空闲时说明原因并重读，不重试', async () => {
    const sent: RuntimeCommand[] = [];
    let generation = 3;
    const debug = detailWith(async (cmd) => {
      sent.push(cmd);
      if (cmd.type === 'assistant_debug_read')
        return { payload: { type: 'session_view', payload: { snapshot: { value: view(generation), observed_sequence: 1 } } } };
      if (cmd.type === 'clear_assistant_debug_session') {
        generation = 4;
        throw new RuntimeClientError('session_not_idle', 'busy');
      }
      throw new Error('unexpected ' + cmd.type);
    });
    debug.openSession('ctl_A');
    const detail = debug.detail!;
    await vi.waitFor(() => expect(detail.current).not.toBeNull());
    expect(await detail.clear()).toBe('rejected');
    const clear = sent.find((cmd) => cmd.type === 'clear_assistant_debug_session');
    expect(clear?.type === 'clear_assistant_debug_session' && clear.payload.expected_generation).toBe(3);
    expect(sent.filter((cmd) => cmd.type === 'clear_assistant_debug_session')).toHaveLength(1);
    expect(detail.clear_error).toContain('不空闲');
    expect(detail.current?.view.conversation_generation).toBe(4);
  });

  it('只为本会话的结构变化重读；返回图谱后不再处理', async () => {
    vi.useFakeTimers();
    let reads = 0;
    const debug = detailWith(async (cmd) => {
      if (cmd.type === 'assistant_debug_read') {
        reads += 1;
        return { payload: { type: 'session_view', payload: { snapshot: { value: view(), observed_sequence: 1 } } } };
      }
      return { payload: { ...graph() } };
    });
    debug.open('A');
    debug.openSession('ctl_A');
    const detail = debug.detail!;
    await vi.waitFor(() => expect(detail.current).not.toBeNull());
    reads = 0;
    debug.observe({ type: 'text_delta', session_id: 'ctl_A' } as never);
    debug.observe({ type: 'run_finished', session_id: 'other' } as never);
    debug.observe({ type: 'run_finished', session_id: 'ctl_A' } as never);
    debug.observe({ type: 'conversation_committed', owner: { type: 'main_session', session_id: 'ctl_A' } } as never);
    await vi.advanceTimersByTimeAsync(1000);
    expect(reads).toBe(1);
    debug.closeSession();
    debug.observe({ type: 'run_finished', session_id: 'ctl_A' } as never);
    await vi.advanceTimersByTimeAsync(1000);
    expect(reads).toBe(1);
  });
});

describe('助理调试图谱画布', () => {
  it('以指针位置为中心缩放，比例限制在 30%–200%', () => {
    const view = { x: 10, y: 20, scale: 1 };
    const zoomed = zoomAt(view, 2, 110, 120);
    // 指针下的画布点 (100, 100) 缩放前后都在 (110, 120)。
    expect([zoomed.x + 100 * zoomed.scale, zoomed.y + 100 * zoomed.scale]).toEqual([110, 120]);
    expect(zoomAt(view, 9, 0, 0).scale).toBe(2);
    expect(zoomAt(view, 0.01, 0, 0).scale).toBe(0.3);
  });

  it('适应窗口时整图放下、水平居中靠上，不超过 100%', () => {
    expect(fitViewport(1000, 800, 400, 300)).toEqual({ scale: 1, x: 300, y: 24 });
    const fitted = fitViewport(548, 400, 1000, 200);
    expect(fitted.scale).toBe(0.5);
    expect(fitted.x).toBe(24);
  });
});
