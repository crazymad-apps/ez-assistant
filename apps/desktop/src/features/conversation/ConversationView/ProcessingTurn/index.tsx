import { useId, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import type {
  AssistantMessageSnapshot,
  ChildTaskTreeItemSnapshot,
  ConversationOwner,
  MessageCardSummary,
  MessageId,
  RunStatus,
  ToolCallId,
} from '@ez-assistant/protocol';
import { Collapse } from '../../../../components/Collapse';
import { Icon } from '../../../../components/Icon';
import type { LiveRunProjection, LiveToolSnapshot } from '../../../../stores/LiveExecutionStore';
import { MessageCardView, type MessageCardsState } from '../../../message-cards';
import { MessageActions } from '../MessageActions';
import { AssistantSegmentView, LiveSegmentView } from '../ToolSegments';
import { ReasoningBox } from '../ReasoningBox';
import { ProcessToolGroup } from '../ProcessToolGroup';
import { formatDateTime, liveRunStatusLabel, runFailureMessage, runStatusLabel } from '../conversationRows';
import { ElapsedTime } from './ElapsedTime';
import { buildTurnTimeline, groupProcessEntries, isRunActive, presentTurn, type TurnEntry } from './presentation';
import shared from '../index.module.scss';
import styles from './index.module.scss';

type TurnFlowItem =
  | Readonly<{ type: 'process'; key: string; entries: readonly TurnEntry[]; first_process: boolean }>
  | Readonly<{ type: 'waiting'; key: string }>
  | Readonly<{ type: 'card'; key: string; card: MessageCardSummary }>
  | Readonly<{ type: 'error'; key: string; text: string }>
  | Readonly<{ type: 'reply'; key: string; entries: readonly TurnEntry[] }>
  | Readonly<{ type: 'card_footer'; key: string }>
  | Readonly<{ type: 'legacy_cards'; key: string; node: ReactNode }>;

export function ProcessingTurn(
  props: Readonly<{
    messages: readonly AssistantMessageSnapshot[];
    live_run: LiveRunProjection | null;
    child_tasks: readonly ChildTaskTreeItemSnapshot[];
    cards?: ReactNode;
    card_items?: MessageCardsState | null;
    card_owner?: ConversationOwner | null;
    render_card?: (card: MessageCardSummary) => ReactNode;
    task?: { status: RunStatus; created_at_ms: number; started_at_ms?: number | null; finished_at_ms: number | null };
    awaiting_feedback?: boolean;
    awaiting_approval?: boolean;
    reveal_message_id?: string | null;
    on_child_open?: (item: ChildTaskTreeItemSnapshot) => void;
    onFork: (message_id: MessageId) => void;
    show_fork: boolean;
    onLiveToolClick: (tool: LiveToolSnapshot) => void;
    onToolClick: (message_id: MessageId, call_id: ToolCallId) => void;
  }>,
) {
  const last = props.messages.at(-1);
  const inherited = props.messages.some((message) => message.inherited);
  const partial = props.messages.some((message) => message.partial);
  const run = inherited ? null : props.live_run;
  const status = partial ? null : run?.status ?? props.task?.status ?? last?.status ?? null;
  const active = !inherited && isRunActive(status);
  const { process, reply } = presentTurn(props.messages, run, status);
  const newest_step = Math.max(0, ...process.map((entry) => entry.step));
  const reveal =
    props.reveal_message_id && process.some((entry) => entry.message_id === props.reveal_message_id)
      ? props.reveal_message_id
      : null;
  const [state, setState] = useState({ open: active || !!reveal, active, newest_step, reveal, reveal_key: 0 });
  const [reasoning_open, setReasoningOpen] = useState<Record<string, boolean>>({});
  // 只对新中间 Step、可靠终态和显式引用定位反应。相同 Step 的增量/提交不覆盖手动选择；
  // 记录最大 Step，加载更早分页不会被当成新输出。render 内校准可在父级定位 effect 前展开。
  let open = state.open;
  if (active !== state.active || newest_step > state.newest_step || reveal !== state.reveal) {
    if (reveal) open = true;
    else if (!active && state.active) open = false;
    else if (active && newest_step > state.newest_step) open = true;
    setState({
      open,
      active,
      newest_step: Math.max(newest_step, state.newest_step),
      reveal,
      reveal_key: state.reveal_key + (reveal && reveal !== state.reveal ? 1 : 0),
    });
  }
  const id = useId();
  const turn_ref = useRef<HTMLElement>(null);
  const header = useRef<HTMLButtonElement>(null);
  useLayoutEffect(() => {
    const active_element = document.activeElement;
    if (
      !open
      && active_element instanceof Element
      && turn_ref.current?.contains(active_element)
      && active_element.closest('[data-process-chunk="true"]')
    ) {
      header.current?.focus();
    }
  }, [open]);
  const clock = {
    status: status ?? 'completed',
    created_at_ms: run?.created_at_ms ?? props.task?.created_at_ms ?? last?.run_created_at_ms ?? null,
    started_at_ms: run?.started_at_ms ?? props.task?.started_at_ms ?? last?.run_started_at_ms ?? null,
    finished_at_ms: run?.finished_at_ms ?? props.task?.finished_at_ms ?? last?.finished_at_ms ?? null,
  };
  let label = '历史记录';
  if (partial) label = '截至分支点';
  else if (!inherited && props.awaiting_approval) label = '等待审批';
  else if (!inherited && props.awaiting_feedback) label = '等待回复';
  else if (run) label = liveRunStatusLabel(run);
  else if (status) label = runStatusLabel(status);
  let error: string | null = null;
  if (!inherited && status === 'failed')
    error = runFailureMessage(run?.model_failure_kind ?? null, run?.error_code ?? null, run?.error_message ?? null);
  else if (!inherited && status === 'interrupted') error = '本轮已中断，请检查已有结果后继续。';
  const renderEntry = (entry: TurnEntry) => (
    <div key={entry.key} data-message-id={entry.message_id ?? undefined}>
      {entry.live ? (
        <LiveSegmentView
          child_tasks={props.child_tasks}
          state_key={entry.key}
          segment={entry.segment}
          is_reasoning_open={false}
          on_reasoning_toggle={() => {}}
          on_child_open={props.on_child_open}
          on_tool_click={props.onLiveToolClick}
        />
      ) : (
        <AssistantSegmentView
          child_tasks={props.child_tasks}
          message_id={entry.message_id!}
          segment={entry.segment}
          is_reasoning_open={false}
          on_reasoning_toggle={() => {}}
          on_child_open={props.on_child_open}
          on_tool_click={props.onToolClick}
        />
      )}
    </div>
  );
  const renderProcessEntries = (entries: readonly TurnEntry[]) =>
    groupProcessEntries(entries).map((group) => {
      const first = group[0]!;
      if (first.segment.type === 'tool_group')
        return (
          <ProcessToolGroup
            key={first.key}
            tools={group.flatMap((entry) =>
              entry.segment.type === 'tool_group'
                ? entry.segment.tools.map((tool) => ({ tool_name: tool.tool_name, is_mcp: !!tool.mcp_identity || tool.input?.value.type === 'mcp' }))
                : [],
            )}
          >
            {group.map(renderEntry)}
          </ProcessToolGroup>
        );
      if (first.segment.type === 'reasoning') {
        const reasoning = group.flatMap((entry) => (entry.segment.type === 'reasoning' ? [entry.segment] : []));
        const summary = reasoning.filter((part) => part.source === 'summary');
        return (
          <div key={first.key} data-message-id={first.message_id ?? undefined}>
            <ReasoningBox
              state_key={first.key}
              text={(summary.length ? summary : reasoning).map((part) => part.text).join('\n')}
              summary={summary.length > 0}
              is_open={reasoning_open[first.key] ?? false}
              on_toggle={() => setReasoningOpen((current) => ({ ...current, [first.key]: !current[first.key] }))}
            />
          </div>
        );
      }
      return renderEntry(first);
    });
  const can_render_cards = Boolean(props.render_card || props.card_owner);
  const card_list = can_render_cards && props.card_items ? props.card_items.cards : [];
  const { timeline, trailing_cards } = buildTurnTimeline(process, card_list);
  const flow: TurnFlowItem[] = [];
  let has_first_process = false;
  for (const block of timeline) {
    if (block.type === 'process') {
      flow.push({ type: 'process', key: block.key, entries: block.entries, first_process: !has_first_process });
      has_first_process = true;
    } else {
      flow.push({ type: 'card', key: `card:${block.card.card_id}`, card: block.card });
    }
  }
  if (process.length === 0 && active && reply.length === 0) {
    flow.push({ type: 'waiting', key: 'waiting' });
  }
  if (error) {
    flow.push({ type: 'error', key: 'run-error', text: error });
  }
  if (reply.length > 0) {
    flow.push({ type: 'reply', key: 'reply', entries: reply });
  }
  for (const card of trailing_cards) {
    flow.push({ type: 'card', key: `card:${card.card_id}`, card });
  }
  if (props.card_items && (props.card_items.error || props.card_items.has_more)) {
    flow.push({ type: 'card_footer', key: 'card-footer' });
  }
  if (props.cards) {
    flow.push({ type: 'legacy_cards', key: 'legacy-cards', node: props.cards });
  }
  const renderCard = (card: MessageCardSummary) => {
    if (props.render_card) return props.render_card(card);
    if (props.card_owner) return <MessageCardView card={card} owner={props.card_owner} />;
    return null;
  };
  return (
    <article
      ref={turn_ref}
      className={shared.assistant_message}
      data-processing-turn="true"
      data-quote-root="true"
      data-quote-role="assistant"
    >
      <button
        ref={header}
        className={styles.header}
        aria-label="处理过程"
        aria-controls={id}
        aria-expanded={open}
        data-scroll-anchor="true"
        onClick={() => setState({ ...state, open: !open })}
        type="button"
      >
        <span className={styles.title}>处理过程</span>
        <span role="status" className={styles.status} data-error={!!error || status === 'cancelled' || undefined}>
          {label}
        </span>
        {!partial && <span className={styles.elapsed}>
          <ElapsedTime run={clock} />
        </span>}
      </button>
      {/* 卡片与各阶段 Collapse 同层排布：收起/展开处理过程不会卸载或重载内嵌 iframe，
          且每张卡片固定锚定在触发它的步骤下方随页面自然滚动。 */}
      {flow.map((item) => {
        if (item.type === 'process') {
          return (
            <Collapse key={`process:${state.reveal_key}:${item.key}`} open={open} id={item.first_process ? id : undefined}>
              <div className={styles.process} data-process-chunk="true">
                {renderProcessEntries(item.entries)}
              </div>
            </Collapse>
          );
        }
        if (item.type === 'waiting') {
          return (
            <Collapse key={`waiting:${state.reveal_key}`} open={open} id={id}>
              <div className={styles.process} data-process-chunk="true">
                <p className={shared.waiting_text}>正在准备…</p>
              </div>
            </Collapse>
          );
        }
        if (item.type === 'card') {
          return (
            <div key={item.key} className={styles.inline_card} data-scroll-anchor="true">
              {renderCard(item.card)}
            </div>
          );
        }
        if (item.type === 'error') {
          return (
            <p key={item.key} className={shared.run_error} role="alert">
              {item.text}
            </p>
          );
        }
        if (item.type === 'reply') {
          return (
            <div key={item.key} className={styles.reply}>
              {item.entries.map(renderEntry)}
            </div>
          );
        }
        if (item.type === 'card_footer') {
          return (
            <div key={item.key} className={styles.card_footer}>
              {props.card_items?.error && (
                <p role="alert">
                  卡片读取失败。
                  <button type="button" onClick={props.card_items.retry}>
                    重试
                  </button>
                </p>
              )}
              {props.card_items?.has_more && (
                <button type="button" onClick={props.card_items.loadMore}>
                  加载更多卡片
                </button>
              )}
            </div>
          );
        }
        return (
          <div key={item.key} className={styles.reply}>
            {item.node}
          </div>
        );
      })}
      {!active && last && (
        <MessageActions
          copy_label="复制助手正文"
          text={props.messages.flatMap(message => message.segments)
            .filter(segment => segment.type === 'text').map(segment => segment.text).join('\n\n')}
          time={partial ? undefined : formatDateTime(clock.finished_at_ms)}
        >
          {props.show_fork && (
            <button
              aria-label="从此消息分叉"
              disabled={!last.can_fork}
              onClick={() => props.onFork(last.message_id)}
              type="button"
            >
              <Icon name="fork" size={15} />
            </button>
          )}
        </MessageActions>
      )}
    </article>
  );
}
