import { useEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type {
  AssistantDebugGraph,
  ConversationInputSourceSnapshot,
  ConversationItem,
  MessageId,
  SessionViewSnapshot,
  ToolCallId,
} from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Checkbox } from '../../../../components/Checkbox';
import { Icon } from '../../../../components/Icon';
import { PresenceBoundary } from '../../../../components/Presence';
import { useRootStore } from '../../../../stores/RootStoreContext';
import type { LiveToolSnapshot } from '../../../../stores/LiveExecutionStore';
import { SystemContextDialog } from '../../../context-panel/SystemContextDialog';
import { ToolDetailDialog, type ToolDetailView } from '../../../conversation/ToolDetailDialog';
import { UserMessage } from '../../../conversation/ConversationView/MessageViews';
import { ProcessingTurn } from '../../../conversation/ConversationView/ProcessingTurn';
import {
  attachLiveTurn,
  groupConversationTurns,
  type ConversationRow,
} from '../../../conversation/ConversationView/conversationRows';
import { SessionActionDialog } from '../../../sessions/SessionActionDialog';
import type { AssistantDebugSessionStore } from '../AssistantDebugSessionStore';
import { formatTime } from '../display';
import styles from './index.module.scss';

type InternalItem = Extract<ConversationItem, { type: 'internal_context' }>;
type DebugRow = ConversationRow | { type: 'internal'; key: string; message: InternalItem };
type SessionKind = 'controller' | 'reception' | 'work';

const KIND_LABEL: Record<SessionKind, string> = { controller: '主控', reception: '分身', work: '工作会话' };

/** 清空确认中“会忘掉什么”，按会话职责区分（功能设计第五节）。 */
const CLEAR_EFFECT: Record<SessionKind, string> = {
  controller: '清空后助理不再记得此前与主人的对话和派过的工作；已派出的工作会话照常运行并汇报。',
  reception: '清空后分身不再记得与该联系人或群的往来。',
  work: '清空后该工作会话从头开始，主控仍按原标题管理它。',
};

/**
 * 内部内容单独成行；其余条目按普通会话分组。内部内容是 user 消息，
 * 本就会开启新的一轮，在它前后切分不会拆开同一 Run 的回复。
 */
function debugRows(items: readonly ConversationItem[], show_internal: boolean): DebugRow[] {
  const rows: DebugRow[] = [];
  let pending: ConversationItem[] = [];
  const flush = () => {
    rows.push(...groupConversationTurns(pending));
    pending = [];
  };
  for (const item of items) {
    if (item.type !== 'internal_context') {
      pending.push(item);
      continue;
    }
    if (!show_internal) continue;
    flush();
    rows.push({ type: 'internal', key: `internal:${item.message_id}`, message: item });
  }
  flush();
  return rows;
}

/** 转达与汇报的来源会话；只在本图谱中查找。 */
function sourceSession(graph: AssistantDebugGraph | null, source: ConversationInputSourceSnapshot | undefined) {
  let session_id: string | null = null;
  if (source?.type === 'controller_delivery') session_id = source.controller_session_id;
  if (source?.type === 'proxy_report') session_id = source.source_session_id;
  return graph?.sessions.find((session) => session.summary.session_id === session_id)?.summary;
}

/** 不能清空的原因；Runtime 仍会再检查一次。 */
function clearBlockers(
  view: SessionViewSnapshot,
  pending_questions: number | null,
  pending_confirmations: number,
): string[] {
  const reasons: string[] = [];
  if (view.active_run) reasons.push('执行中');
  if (view.queue.items.length) reasons.push('排队');
  if (pending_questions) reasons.push('待回答');
  if (view.approvals.items.length) reasons.push('待审批');
  if (view.session.active_compaction) reasons.push('压缩中');
  if (pending_confirmations) reasons.push('待主人确认');
  return reasons;
}

export const DebugSession = observer(function DebugSession({
  store,
  graph,
  onBack,
  onOpenSession,
}: Readonly<{
  store: AssistantDebugSessionStore;
  graph: AssistantDebugGraph | null;
  onBack(): void;
  /** 打开转达来源（主控或工作会话）的详情。 */
  onOpenSession(session_id: string): void;
}>) {
  const root = useRootStore();
  const list_ref = useRef<HTMLDivElement>(null);
  const [confirming, setConfirming] = useState(false);
  const [detail, setDetail] = useState<{ detail: ToolDetailView | null; error: string | null; is_loading: boolean } | null>(
    null,
  );
  const current = store.current;
  const view = current?.view ?? null;
  const debug_session = graph?.sessions.find((session) => session.summary.session_id === store.session_id) ?? null;
  // 不在本图谱里的只会是通信记录跳转到的对方主控。
  const kind: SessionKind = debug_session?.kind ?? 'controller';
  const contact = debug_session?.contact_id
    ? graph?.contacts.find((item) => item.contact.contact_id === debug_session.contact_id)
    : undefined;
  const blockers = view
    ? clearBlockers(
        view,
        debug_session?.pending_question_count ?? null,
        kind === 'reception' ? (contact?.pending_confirmation_count ?? 0) : 0,
      )
    : [];
  const online = root.local_connection.state === 'connected';
  const live_run = root.live_execution.runForSession(store.session_id);
  const rows = attachLiveTurn(
    debugRows(store.items, store.show_internal) as ConversationRow[],
    live_run,
    null,
  ) as DebugRow[];

  // 让实时投影知道已读到的 Run，打开时正在执行的会话也能接上流式输出。
  useEffect(() => {
    if (current) root.live_execution.reconcileSession(current.view, current.observed_at_ms, current.observed_sequence);
  }, [current, root]);

  // 定位到送达消息；首次读到所在页后滚动一次。
  const anchor = store.anchor_message_id;
  const anchored = anchor !== null && store.items.some((item) => item.message_id === anchor);
  useEffect(() => {
    if (!anchored || !anchor) return;
    const element = list_ref.current?.querySelector<HTMLElement>(`[data-message-id="${CSS.escape(anchor)}"]`);
    element?.scrollIntoView({ block: 'center' });
  }, [anchored, anchor, store.show_internal]);

  const openToolDetail = async (message_id: MessageId, call_id: ToolCallId) => {
    setDetail({ detail: null, error: null, is_loading: true });
    try {
      setDetail({ detail: await store.toolDetail(message_id, call_id), error: null, is_loading: false });
    } catch (error) {
      setDetail({ detail: null, error: error instanceof Error ? error.message : '无法读取工具详情。', is_loading: false });
    }
  };
  const openLiveToolDetail = (tool: LiveToolSnapshot) =>
    setDetail({
      detail: {
        source: 'live',
        tool_name: tool.tool_name,
        mcp_identity: tool.mcp_identity,
        status: tool.status,
        input: tool.input,
        request_json: null,
        result_summary: null,
        result_json: null,
        recall: null,
        stdout: tool.stdout.trim() || null,
        stderr: tool.stderr.trim() || null,
        error: null,
        files: [],
        output_truncated: false,
        historical_fields_missing: true,
      },
      error: null,
      is_loading: false,
    });

  const title = view?.session.title || '未命名会话';
  const clear_title = blockers.length ? `不能清空：${blockers.join('、')}` : '清空会话';
  let body;
  if (!view && store.error)
    body = (
      <div className={styles.state}>
        <p role="alert">{store.error}</p>
        <Button onClick={() => void store.load()}>重试</Button>
      </div>
    );
  else if (!view)
    body = (
      <p className={styles.state} role="status">
        正在读取会话…
      </p>
    );
  else
    body = (
      <div className={styles.list} ref={list_ref} role="log" aria-label="会话记录">
        <div className={styles.column}>
          {store.page?.has_more && (
            <Button size="small" disabled={store.loading_older} onClick={() => void store.loadOlder()}>
              {store.loading_older ? '正在读取…' : '加载更早的记录'}
            </Button>
          )}
          {rows.length === 0 && <p className={styles.state}>会话还没有内容。</p>}
          {rows.map((row) => {
            if (row.type === 'internal')
              return <InternalRow key={row.key} item={row.message} highlight={row.message.message_id === anchor} />;
            if (row.type === 'user')
              return (
                <UserMessage
                  key={row.message.message_id}
                  attachments={row.message.attachments ?? []}
                  message={row.message}
                  navigation_highlight={row.message.message_id === anchor}
                  on_attachment_click={() => {}}
                  source_session={sourceSession(graph, row.message.source)}
                  on_source_open={(source) => onOpenSession(source.session_id)}
                />
              );
            if (row.type === 'assistant_turn')
              return (
                <ProcessingTurn
                  key={`${store.page?.generation}:${row.key}`}
                  messages={row.messages}
                  live_run={row.live_run ?? null}
                  child_tasks={
                    row.run_id ? (store.page?.child_tasks ?? []).filter((item) => item.task.parent_run_id === row.run_id) : []
                  }
                  awaiting_approval={view.approvals.items.some((approval) => approval.run_id === row.run_id)}
                  onFork={() => {}}
                  show_fork={false}
                  onLiveToolClick={openLiveToolDetail}
                  onToolClick={(message_id, call_id) => void openToolDetail(message_id, call_id)}
                />
              );
            if (row.type === 'context_summary')
              return (
                <details key={row.message.message_id} className={styles.internal_part} data-message-id={row.message.message_id}>
                  <summary>上下文摘要</summary>
                  <pre>{row.message.text}</pre>
                </details>
              );
            return (
              <p key={row.message.message_id} className={styles.notice}>
                控制结果
              </p>
            );
          })}
        </div>
      </div>
    );

  return (
    <section className={styles.detail} aria-label="会话详情">
      <header className={styles.header}>
        <Button variant="text" size="small" onClick={onBack}>
          <Icon name="chevron-left" size={14} />
          图谱
        </Button>
        <span className={styles.kind}>{KIND_LABEL[kind]}</span>
        <h2 title={`${title}（${store.session_id}）`}>{title}</h2>
        {view && <small>更新于 {formatTime(view.session.updated_at_ms)}</small>}
        <div className={styles.spacer} />
        <label className={styles.toggle}>
          <Checkbox
            variant="switch"
            role="switch"
            checked={store.show_internal}
            onChange={(event) => store.setShowInternal(event.target.checked)}
          />
          显示内部内容
        </label>
        <Button size="small" disabled={!online || store.system_context_loading} onClick={() => void store.openSystemContext()}>
          系统提示
        </Button>
        <Button
          size="small"
          variant="danger"
          title={clear_title}
          disabled={!online || !view || blockers.length > 0 || store.clearing}
          onClick={() => setConfirming(true)}
        >
          清空会话
        </Button>
      </header>
      {view && blockers.length > 0 && <p className={styles.hint}>不能清空：{blockers.join('、')}</p>}
      {store.anchor_notice && <p className={styles.hint}>{store.anchor_notice}</p>}
      {store.clear_error && (
        <p className={styles.error} role="alert">
          {store.clear_error}
        </p>
      )}
      {view && store.error && (
        <p className={styles.error} role="alert">
          {store.error}
        </p>
      )}
      {body}
      <PresenceBoundary present={detail !== null}>
        {detail && (
          <ToolDetailDialog
            detail={detail.detail}
            error={detail.error}
            is_loading={detail.is_loading}
            on_close={() => setDetail(null)}
          />
        )}
      </PresenceBoundary>
      <PresenceBoundary present={store.system_context !== null}>
        {store.system_context && (
          <SystemContextDialog snapshot={store.system_context} on_close={() => store.closeSystemContext()} />
        )}
      </PresenceBoundary>
      <PresenceBoundary present={confirming}>
        {confirming && (
          <SessionActionDialog
            title={`清空「${title}」？`}
            confirm_label="清空"
            is_danger
            is_pending={store.clearing}
            pending_label="正在清空…"
            on_cancel={() => setConfirming(false)}
            on_confirm={() => {
              void store.clear().then(() => setConfirming(false));
            }}
          >
            <p>{CLEAR_EFFECT[kind]}</p>
            <p>清空不可恢复：会话的上下文和执行记录被丢弃，系统提示按当前设置重新生成。</p>
            <p>私聊与群聊消息、联系人聊天记录、登记事项、助理间通信记录、记忆和计划不受影响。</p>
          </SessionActionDialog>
        )}
      </PresenceBoundary>
    </section>
  );
});

/** 长文默认折叠；按来源标注。 */
function InternalRow({ item, highlight }: Readonly<{ item: InternalItem; highlight: boolean }>) {
  return (
    <article
      className={styles.internal}
      data-message-id={item.message_id}
      data-navigation-highlight={highlight || undefined}
      aria-label="内部内容"
    >
      <span className={styles.internal_label}>内部内容 · 模型可见，主人不可见</span>
      {item.parts.map((part, index) => (
        <details key={index} className={styles.internal_part} open={highlight || part.text.length <= 600}>
          <summary>
            <code>{part.kind}</code>
            {part.text.length > 600 && <span>{part.text.length} 字</span>}
          </summary>
          <pre>{part.text}</pre>
        </details>
      ))}
    </article>
  );
}
