import { render } from "../support/renderWithAppearance";
import { act, cleanup, fireEvent, screen } from '@testing-library/react';
import { afterEach, describe, expect, it, vi } from 'vitest';
import type { AssistantMessageSnapshot, AssistantSegment, MessageCardSummary } from '@ez-assistant/protocol';
import { RootStore } from '../../src/stores/RootStore';
import { RootStoreProvider } from '../../src/stores/RootStoreContext';
import { emptyRun, hostClockAnchor } from '../../src/stores/liveExecutionProjection';
import type { LiveRunProjection } from '../../src/stores/LiveExecutionStore';
import { ProcessingTurn } from '../../src/features/conversation/ConversationView/ProcessingTurn';
import {
  attachLiveTurn,
  groupConversationTurns,
} from '../../src/features/conversation/ConversationView/conversationRows';
import {
  groupProcessEntries,
  presentTurn,
} from '../../src/features/conversation/ConversationView/ProcessingTurn/presentation';

const noop = () => {};
const options = { child_tasks: [], onFork: noop, show_fork: true, onLiveToolClick: noop, onToolClick: noop };
function message(
  id: string,
  step: number,
  segments: AssistantSegment[],
  status: AssistantMessageSnapshot['status'] = 'running',
): AssistantMessageSnapshot {
  return {
    inherited: false,
    partial: false,
    message_id: id,
    run_id: 'r',
    step,
    attempt: 1,
    segments,
    status,
    created_at_ms: null,
    run_created_at_ms: 1000,
    run_started_at_ms: 1000,
    finished_at_ms: status === 'completed' ? 9000 : null,
    usage: null,
    can_fork: true,
    fork_point: id,
    feedback: null,
  };
}
function live(): LiveRunProjection {
  return {
    ...emptyRun('s', 'r', 1000),
    started_at_ms: 1000,
    status: 'running',
    active_step: 1,
    steps: [{ step: 1, segments: [{ type: 'reasoning', source: 'raw', part_id: 'thought', text: '检查资料' }] }],
  };
}
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

describe('processing turn', () => {
  it('replaces a terminated live step with its committed message', () => {
    const segments = [
      { type: 'reasoning' as const, source: 'raw' as const, part_id: 'thought', text: '检查资料' },
      { type: 'text' as const, part_id: 'answer', text: '保留正文' },
    ];
    const run = { ...live(), status: 'cancelled' as const, steps: [{ step: 1, segments }] };
    expect(presentTurn([], run).reply).toHaveLength(1);
    const result = presentTurn([message('committed', 1, segments, 'cancelled')], run);
    expect(result.reply).toMatchObject([{ live: false, message_id: 'committed' }]);
    expect(result.process).toMatchObject([{ live: false, message_id: 'committed' }]);
  });

  it('renders inherited partial history without future status, full duration or a live tail', () => {
    const store = new RootStore();
    const inherited = {
      ...message('retained', 1, [{ type: 'text', part_id: 'prefix', text: '可靠前缀' }], 'completed'),
      inherited: true,
      partial: true,
    };
    const rows = attachLiveTurn(groupConversationTurns([{ type: 'assistant', ...inherited }]), live(), null);
    expect(rows).toHaveLength(1);
    expect(rows[0]?.type === 'assistant_turn' && rows[0].live_run).toBeUndefined();
    const mounted = render(<RootStoreProvider store={store}>
      <ProcessingTurn {...options} messages={[inherited]} live_run={live()} awaiting_approval />
    </RootStoreProvider>);
    expect(screen.getByRole('status')).toHaveTextContent('截至分支点');
    expect(screen.queryByLabelText('处理耗时')).not.toBeInTheDocument();
    expect(screen.getByText('可靠前缀')).toBeVisible();
    expect(screen.queryByText('检查资料')).not.toBeInTheDocument();
    expect(screen.queryByText('等待审批')).not.toBeInTheDocument();
    mounted.rerender(<RootStoreProvider store={store}>
      <ProcessingTurn {...options} messages={[{ ...inherited, partial: false }]} live_run={null} />
    </RootStoreProvider>);
    expect(screen.getByRole('status')).toHaveTextContent('已完成');
    store.dispose();
  });

  it.each(['same-message', 'later-tool-message'] as const)(
    'keeps the last body visible after tool-ended completion and history reload: %s', async (placement) => {
      const store = new RootStore();
      const tool: AssistantSegment = { type: 'tool_group', tools: [{
        call_id: 'question', tool_name: 'request_user_input', status: 'completed', summary: null,
        input: { value: { type: 'unavailable' }, truncated: false, redacted: false },
      }] };
      const text: AssistantSegment = { type: 'text', part_id: 'delivery', text: '已生成 10 米乘 10 米库房平面图。' };
      const messages = [
        message('progress', 1, [{ type: 'text', part_id: 'p', text: '我先读取图纸。' }, tool], 'completed'),
        message('delivery', 2, placement === 'same-message' ? [text, tool] : [text], 'completed'),
        ...(placement === 'later-tool-message' ? [message('question', 3, [tool], 'completed')] : []),
      ];
      const view = (run: LiveRunProjection | null) => <RootStoreProvider store={store}>
        <ProcessingTurn {...options} messages={messages} live_run={run} />
      </RootStoreProvider>;
      const mounted = render(view({ ...live(), steps: [] }));
      fireEvent.click(screen.getByRole('button', { name: '处理过程' }));
      await vi.waitFor(() => expect(screen.queryByText(text.text)).not.toBeInTheDocument());
      mounted.rerender(view({ ...live(), status: 'completed', steps: [], finished_at_ms: 9000 }));
      expect(screen.getByRole('button', { name: '处理过程' })).toHaveAttribute('aria-expanded', 'false');
      expect(screen.getByText(text.text)).toBeVisible();
      expect(screen.queryByText('我先读取图纸。')).not.toBeInTheDocument();
      mounted.unmount();
      render(view(null));
      expect(screen.getByText(text.text)).toBeVisible();
      expect(screen.getByText(text.text).closest('[data-message-id]')).toHaveAttribute('data-message-id', 'delivery');
      fireEvent.click(screen.getByRole('button', { name: '处理过程' }));
      expect(screen.getAllByText(text.text)).toHaveLength(1);
      expect(screen.getByText('我先读取图纸。')).toBeVisible();
      expect(screen.getAllByRole('button', { name: /工具调用：/ }).length).toBeGreaterThan(0);
      store.dispose();
    },
  );

  it('keeps active tool steps inside the process and does not invent a reply for tool-only history', () => {
    const tool: AssistantSegment = { type: 'tool_group', tools: [] };
    const messages = [message('m', 1, [{ type: 'text', part_id: 'p', text: '仍在读取' }, tool], 'completed')];
    expect(presentTurn(messages, null, 'running').reply).toHaveLength(0);
    expect(presentTurn(messages, null, 'completed').reply).toHaveLength(1);
    expect(presentTurn([message('m', 1, [tool], 'completed')], null).reply).toHaveLength(0);
  });

  it('keeps manual collapse across deltas and commit, opens for a new intermediate step, freezes on completion', () => {
    const store = new RootStore();
    const view = (messages: AssistantMessageSnapshot[], run: LiveRunProjection | null) => (
      <RootStoreProvider store={store}>
        <ProcessingTurn {...options} messages={messages} live_run={run} />
      </RootStoreProvider>
    );
    const { rerender } = render(view([], live()));
    const header = screen.getByRole('button', { name: '处理过程' });
    expect(header).toHaveAttribute('aria-expanded', 'true');
    fireEvent.click(header);
    rerender(
      view([], {
        ...live(),
        steps: [
          { step: 1, segments: [{ type: 'reasoning', source: 'raw', part_id: 'thought', text: '检查资料，继续分析' }] },
        ],
      }),
    );
    expect(header).toHaveAttribute('aria-expanded', 'false');
    const committed = message('m1', 1, [{ type: 'reasoning', part_id: 'thought', text: '检查资料，继续分析' }]);
    rerender(view([committed], { ...live(), steps: [] }));
    expect(header).toHaveAttribute('aria-expanded', 'false');
    rerender(
      view([committed], {
        ...live(),
        active_step: 2,
        steps: [{ step: 2, segments: [{ type: 'reasoning', source: 'raw', part_id: 'next', text: '下一步' }] }],
      }),
    );
    expect(header).toHaveAttribute('aria-expanded', 'true');
    const final = message('m2', 2, [{ type: 'text', part_id: 'answer', text: '最终回复始终可见' }], 'completed');
    rerender(view([{ ...committed, status: 'completed' }, final], null));
    expect(header).toHaveAttribute('aria-expanded', 'false');
    expect(screen.getByText('最终回复始终可见')).toBeVisible();
    expect(screen.getByLabelText('处理耗时')).toHaveTextContent('8秒');
  });

  it('prefers provider summary within reasoning, without creating a second expandable copy', () => {
    const store = new RootStore();
    const run = {
      ...live(),
      steps: [
        {
          step: 1,
          segments: [
            { type: 'reasoning' as const, source: 'raw' as const, part_id: 'raw', text: '不重复显示的原文' },
            {
              type: 'reasoning' as const,
              source: 'summary' as const,
              part_id: 'summary',
              text: '**已经找到两个关键差异**，检查 `mesh`',
            },
          ],
        },
      ],
    };
    render(
      <RootStoreProvider store={store}>
        <ProcessingTurn {...options} messages={[]} live_run={run} />
      </RootStoreProvider>,
    );
    expect(screen.getByLabelText('思考摘要')).toHaveTextContent(/^已经找到两个关键差异，检查 mesh$/);
    expect(screen.getByText('已经找到两个关键差异')).toHaveAttribute('data-streamdown', 'strong');
    expect(screen.getByText('mesh').closest('code')).not.toBeNull();
    expect(screen.queryByRole('button', { name: '思考过程' })).not.toBeInTheDocument();
    expect(screen.queryByText('不重复显示的原文')).not.toBeInTheDocument();
  });

  it('groups only adjacent tools across messages and preserves each detail target', () => {
    const store = new RootStore();
    const onToolClick = vi.fn();
    const tool = (id: string): AssistantSegment => ({
      type: 'tool_group',
      tools: [
        {
          call_id: id,
          tool_name: 'read_file',
          status: 'completed',
          summary: null,
          input: { value: { type: 'unavailable' }, truncated: false, redacted: false },
        },
      ],
    });
    const messages = [
      message('m1', 1, [tool('a')]),
      message('m2', 2, [tool('b')]),
      message('m3', 3, [{ type: 'text', part_id: 'progress', text: '查阅结果' }, tool('c')]),
    ];
    expect(groupProcessEntries(presentTurn(messages, live()).process).map((group) => group.length)).toEqual([
      2, 1, 1, 1,
    ]);
    render(
      <RootStoreProvider store={store}>
        <ProcessingTurn
          {...options}
          onToolClick={onToolClick}
          messages={messages}
          live_run={{ ...live(), steps: [] }}
        />
      </RootStoreProvider>,
    );
    fireEvent.click(screen.getAllByRole('button', { name: '工具调用：读取文件' })[0]!);
    fireEvent.click(screen.getAllByRole('button', { name: /read file完成/ })[1]!);
    expect(onToolClick).toHaveBeenCalledWith('m2', 'b');
    expect(screen.getAllByRole('button', { name: '工具调用：读取文件' })[1]!).toHaveAttribute('aria-expanded', 'false');
  });

  it('uses stable row identities for live-to-history handoff and separates compaction boundaries', () => {
    const first = attachLiveTurn([], live(), null)[0]!;
    const committed = message('m1', 1, [{ type: 'text', part_id: 'p', text: '正文' }]);
    const next = attachLiveTurn(groupConversationTurns([{ type: 'assistant', ...committed }]), live(), null)[0]!;
    expect(first.type === 'assistant_turn' && first.key).toBe(next.type === 'assistant_turn' && next.key);
    const rows = attachLiveTurn(
      groupConversationTurns([
        { type: 'assistant', ...committed },
        {
          type: 'user',
          inherited: false,
          message_id: 'u',
          input_id: null,
          text: '中断边界',
          created_at_ms: 0,
          attachment_ids: [],
          quotes: [],
          source: { type: 'user' },
        },
        { type: 'assistant', ...committed, message_id: 'm2' },
      ]),
      live(),
      null,
    );
    expect(rows[0]?.type === 'assistant_turn' && rows[0].live_run).toBeUndefined();
    expect(rows[2]?.type === 'assistant_turn' && rows[2].live_run).toBeTruthy();
    expect(rows[0]?.type === 'assistant_turn' && rows[0].key).not.toBe(
      rows[2]?.type === 'assistant_turn' && rows[2].key,
    );
  });

  it('does not mount an execution timer before starting or for a cancelled queued input', () => {
    const store = new RootStore();
    const interval = vi.spyOn(window, 'setInterval');
    const view = (run: LiveRunProjection) => <RootStoreProvider store={store}>
      <ProcessingTurn {...options} messages={[]} live_run={run} />
    </RootStoreProvider>;
    const accepted = emptyRun('s', 'r', 1);
    const { rerender } = render(view(accepted));
    expect(screen.getByRole('status')).toHaveTextContent('等待执行');
    expect(screen.queryByLabelText('处理耗时')).not.toBeInTheDocument();
    expect(interval).not.toHaveBeenCalled();
    rerender(view({ ...accepted, status: 'cancelled', finished_at_ms: 1_000_000 }));
    expect(screen.queryByLabelText('处理耗时')).not.toBeInTheDocument();
    expect(interval).not.toHaveBeenCalled();
  });

  it('advances while waiting, stops on terminal feedback, and keeps unknown time unavailable', () => {
    vi.useFakeTimers();
    const now = vi.spyOn(performance, 'now').mockReturnValue(100);
    const store = new RootStore();
    store.live_execution.clock_anchor = hostClockAnchor(5000, 100);
    const view = (run: LiveRunProjection) => (
      <RootStoreProvider store={store}>
        <ProcessingTurn {...options} messages={[]} live_run={run} awaiting_feedback />
      </RootStoreProvider>
    );
    const { rerender } = render(view(live()));
    expect(screen.getByRole('status')).toHaveTextContent('等待回复');
    expect(screen.getByLabelText('处理耗时')).toHaveTextContent('4秒');
    act(() => {
      now.mockReturnValue(2100);
      vi.advanceTimersByTime(2000);
    });
    expect(screen.getByLabelText('处理耗时')).toHaveTextContent('6秒');
    rerender(view({ ...live(), status: 'completed', finished_at_ms: 7000 }));
    act(() => {
      now.mockReturnValue(90100);
      vi.advanceTimersByTime(90000);
    });
    expect(screen.getByLabelText('处理耗时')).toHaveTextContent('6秒');
    rerender(view({ ...live(), started_at_ms: null }));
    expect(screen.queryByLabelText('处理耗时')).not.toBeInTheDocument();
  });

  it('reveals a historical intermediate message before positioning its quote and keeps errors outside collapse', () => {
    const store = new RootStore();
    const messages = [
      message('middle', 1, [{ type: 'text', part_id: 'p', text: '引用的中间说明' }], 'failed'),
      message('final', 2, [{ type: 'text', part_id: 'p2', text: '部分结果' }], 'failed'),
    ];
    const view = (reveal?: string) => (
      <RootStoreProvider store={store}>
        <ProcessingTurn {...options} messages={messages} live_run={null} reveal_message_id={reveal} />
      </RootStoreProvider>
    );
    const { rerender } = render(view());
    expect(screen.queryByText('引用的中间说明')).not.toBeInTheDocument();
    expect(screen.getByRole('alert')).toBeVisible();
    rerender(view('middle'));
    expect(screen.getByText('引用的中间说明')).toBeVisible();
    rerender(view());
    expect(screen.getByRole('button', { name: '处理过程' })).toHaveAttribute('aria-expanded', 'true');
  });

  it('anchors HITL cards inline at their invoking step so subsequent steps flow below without remounting', () => {
    const store = new RootStore();
    let mounts = 0;
    function SpyCard({ card }: { card: MessageCardSummary }) {
      return (
        <section
          data-testid={`card-${card.card_id}`}
          ref={(node) => {
            if (node && !node.dataset.counted) {
              node.dataset.counted = '1';
              mounts += 1;
            }
          }}
        >
          {card.title}
        </section>
      );
    }
    const qr_card: MessageCardSummary = {
      card_id: 'card-qr',
      owner: { type: 'main_session', session_id: 's' },
      run_id: 'r',
      anchor_message_id: 'msg-1',
      tool_call_id: 'call-qr',
      title: 'WhatsApp 扫码登录',
      source: { type: 'plugin', name: 'whatsapp', entry_id: 'qr', published_sha256: 'abc' },
      position: 1,
      snapshot_revision: 0,
      inherited: false,
      awaiting_interaction: true,
    };
    const card_items = { cards: [qr_card], error: false, has_more: false, retry: noop, loadMore: noop };
    const live_step1: LiveRunProjection = {
      ...emptyRun('s', 'r', 1000),
      started_at_ms: 1000,
      status: 'running',
      active_step: 1,
      steps: [{
        step: 1,
        segments: [
          { type: 'text', part_id: 't1', text: '先登录账号' },
          {
            type: 'tool_group',
            group_id: 'g1',
            tools: [{
              call_id: 'call-qr',
              tool_name: 'publish_card',
              input: { value: { type: 'general', summary: 'qr' }, truncated: false, redacted: false },
              status: 'running',
              stdout: '',
              stderr: '',
            }],
          },
        ],
      }],
    };
    const { rerender } = render(
      <RootStoreProvider store={store}>
        <ProcessingTurn
          {...options}
          messages={[]}
          live_run={live_step1}
          card_items={card_items}
          render_card={(card) => <SpyCard card={card} />}
        />
      </RootStoreProvider>,
    );
    expect(screen.getByTestId('card-card-qr')).toBeVisible();
    expect(mounts).toBe(1);

    // Step 1 提交，Step 2 继续思考和执行：扫码卡片必须留在 Step 1 下方，Step 2 出现在卡片下方。
    const step1_committed = message('msg-1', 1, [
      { type: 'text', part_id: 't1', text: '先登录账号' },
      {
        type: 'tool_group',
        tools: [{
          call_id: 'call-qr',
          tool_name: 'publish_card',
          status: 'completed',
          input: { value: { type: 'general', summary: 'qr' }, truncated: false, redacted: false },
          summary: null,
        }],
      },
    ], 'running');
    const live_step2: LiveRunProjection = {
      ...live_step1,
      active_step: 2,
      steps: [
        {
          step: 2,
          segments: [
            { type: 'text', part_id: 't2', text: '已登录，继续查询会话列表' },
            {
              type: 'tool_group',
              group_id: 'g2',
              tools: [{
                call_id: 'call-list',
                tool_name: 'list_chats',
                input: { value: { type: 'general', summary: 'list' }, truncated: false, redacted: false },
                status: 'running',
                stdout: '',
                stderr: '',
              }],
            },
          ],
        },
      ],
    };
    rerender(
      <RootStoreProvider store={store}>
        <ProcessingTurn
          {...options}
          messages={[step1_committed]}
          live_run={live_step2}
          card_items={{ ...card_items, cards: [{ ...qr_card, awaiting_interaction: false }] }}
          render_card={(card) => <SpyCard card={card} />}
        />
      </RootStoreProvider>,
    );
    const step1_text = screen.getByText('先登录账号');
    const card_node = screen.getByTestId('card-card-qr');
    const step2_text = screen.getByText('已登录，继续查询会话列表');
    expect(step1_text.compareDocumentPosition(card_node) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(card_node.compareDocumentPosition(step2_text) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(mounts).toBe(1);
  });

  it('preserves chronological inline cards across process collapse/expand and falls back cleanly', () => {
    const store = new RootStore();
    let card1_mounts = 0;
    const card1: MessageCardSummary = {
      card_id: 'card-1',
      owner: { type: 'main_session', session_id: 's' },
      run_id: 'r',
      anchor_message_id: 'msg-1',
      tool_call_id: null,
      title: '阶段一卡片',
      source: { type: 'plugin', name: 'p', entry_id: 'e1', published_sha256: 'a' },
      position: 1,
      snapshot_revision: 0,
      inherited: false,
      awaiting_interaction: false,
    };
    const card2: MessageCardSummary = {
      ...card1,
      card_id: 'card-2',
      anchor_message_id: 'msg-2',
      tool_call_id: 'call-2',
      title: '阶段二卡片',
      position: 2,
    };
    const trailing_card: MessageCardSummary = {
      ...card1,
      card_id: 'card-fallback',
      anchor_message_id: 'msg-unmatched',
      tool_call_id: null,
      title: '兜底卡片',
      position: 3,
    };
    const messages = [
      message('msg-1', 1, [{ type: 'text', part_id: 'p1', text: '第一步思考说明' }], 'completed'),
      message('msg-2', 2, [{
        type: 'tool_group',
        tools: [{
          call_id: 'call-2',
          tool_name: 'publish_card',
          status: 'completed',
          input: { value: { type: 'general', summary: 'card2' }, truncated: false, redacted: false },
          summary: null,
        }],
      }], 'completed'),
      message('msg-3', 3, [{ type: 'text', part_id: 'p3', text: '全部处理完成' }], 'completed'),
    ];
    render(
      <RootStoreProvider store={store}>
        <ProcessingTurn
          {...options}
          messages={messages}
          live_run={null}
          card_items={{ cards: [card1, card2, trailing_card], error: false, has_more: false, retry: noop, loadMore: noop }}
          render_card={(card) => (
            <section
              data-testid={`card-${card.card_id}`}
              ref={(node) => {
                if (card.card_id === 'card-1' && node && !node.dataset.counted) {
                  node.dataset.counted = '1';
                  card1_mounts += 1;
                }
              }}
            >
              {card.title}
            </section>
          )}
        />
      </RootStoreProvider>,
    );
    // 默认折叠时，卡片按阶段顺序展示在最终回复之前，兜底卡片仍在最终回复之后。
    expect(screen.queryByText('第一步思考说明')).not.toBeInTheDocument();
    const c1 = screen.getByTestId('card-card-1');
    const c2 = screen.getByTestId('card-card-2');
    const reply = screen.getByText('全部处理完成');
    const fallback = screen.getByTestId('card-card-fallback');
    expect(c1.compareDocumentPosition(c2) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(c2.compareDocumentPosition(reply) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(reply.compareDocumentPosition(fallback) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();

    // 展开与再次收起「处理过程」不会卸载卡片，且展开后卡片精确嵌在对应步骤下方。
    const toggle = screen.getByRole('button', { name: '处理过程' });
    fireEvent.click(toggle);
    const step1 = screen.getByText('第一步思考说明');
    expect(step1.compareDocumentPosition(c1) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(c1.compareDocumentPosition(c2) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fireEvent.click(toggle);
    expect(card1_mounts).toBe(1);
  });
});

it('does not append an empty main turn for an unstarted Run', () => {
  expect(attachLiveTurn([], emptyRun('s', 'queued', 1), null)).toEqual([]);
});
