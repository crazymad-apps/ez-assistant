import { useCallback, useEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type {
  AssistantListItem,
  AssistantMemoryRequestDecision,
  AssistantMemoryRequestSnapshot,
} from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { TextInput } from '../../../../components/TextInput';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { failureMessage } from '../../AssistantStore';
import { contactTime } from '../ContactsSection';
import panelStyles from '../index.module.scss';
import styles from './index.module.scss';

type EditDraft = Readonly<{ request_id: string; category: string; content: string }>;

const ACTION_LABEL: Record<AssistantMemoryRequestSnapshot['action'], string> = {
  create: '新增',
  update: '修改',
  delete: '删除',
};

/** 修改与删除申请的目标自提出后被改过或删掉时，不能原样批准。 */
export function targetChanged(request: AssistantMemoryRequestSnapshot): boolean {
  if (request.action === 'create') return false;
  return request.current?.revision !== request.original_revision;
}

/**
 * 分身对助理记忆提出的变更申请（v0.37.2 F01）。申请由 Host 持久保存，本分区只持有查询结果，
 * 收到 `assistant_memory_requests_changed` 或处理完成后重读；没有申请时不占位。
 */
export const MemoryRequestsSection = observer(function MemoryRequestsSection({ item }: { item: AssistantListItem }) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const id = item.assistant_id;
  const revision = store.memory_request_revisions[id] ?? 0;
  const [requests, setRequests] = useState<AssistantMemoryRequestSnapshot[]>([]);
  const [error, setError] = useState('');
  const [feedback, setFeedback] = useState('');
  const [busy_id, setBusyId] = useState<string | null>(null);
  const [editing, setEditing] = useState<EditDraft | null>(null);
  const request = useRef(0);

  const load = useCallback(async () => {
    if (!client) return;
    const token = ++request.current;
    setError('');
    try {
      const { payload } = await client.command({
        type: 'list_assistant_memory_requests',
        payload: { assistant_id: id },
      });
      if (token === request.current) setRequests(payload.requests);
    } catch (cause) {
      if (token === request.current) setError(failureMessage(cause));
    }
  }, [client, id]);

  useEffect(() => {
    setRequests([]);
    setEditing(null);
    setFeedback('');
  }, [id]);

  useEffect(() => {
    void load();
  }, [load, revision]);

  async function resolve(target: AssistantMemoryRequestSnapshot, decision: AssistantMemoryRequestDecision) {
    if (!client || busy_id) return;
    setBusyId(target.request_id);
    setFeedback('');
    // 结果返回前发起的列表读取作废，以处理结果中的列表为准。
    const token = ++request.current;
    try {
      const { payload } = await client.command({
        type: 'resolve_assistant_memory_request',
        payload: { assistant_id: id, request_id: target.request_id, decision },
      });
      if (token === request.current) setRequests(payload.requests);
      if (payload.applied) {
        if (editing?.request_id === target.request_id) setEditing(null);
      } else if (target.action === 'create') {
        setFeedback('助理记忆已满，请先在助理设置中整理记忆后再批准。');
      } else {
        setFeedback('原条目已变化，请核对当前内容后再处理。');
      }
    } catch (cause) {
      setFeedback(failureMessage(cause));
      await load();
    } finally {
      setBusyId(null);
    }
  }

  if (!requests.length && !error && !feedback) return null;

  return (
    <section className={panelStyles.section} aria-label="记忆申请">
      <header className={panelStyles.section_header}>
        <h3>
          记忆申请
          {requests.length > 0 && (
            <span className={styles.count} aria-label={`${requests.length} 条待处理`}>
              {requests.length}
            </span>
          )}
        </h3>
      </header>
      {error && (
        <p role="alert" className={panelStyles.error}>
          加载失败 ·{' '}
          <button type="button" className={panelStyles.link} onClick={() => void load()}>
            重试
          </button>
        </p>
      )}
      {feedback && (
        <p role="status" className={styles.feedback}>
          <span>{feedback}</span>
          <button type="button" className={panelStyles.link} onClick={() => setFeedback('')}>
            知道了
          </button>
        </p>
      )}
      <ul className={styles.requests}>
        {requests.map((entry) => {
          const changed = targetChanged(entry);
          const busy = busy_id !== null;
          const draft = editing?.request_id === entry.request_id ? editing : null;
          return (
            <li key={entry.request_id} className={styles.request}>
              <div className={styles.meta}>
                <span className={styles.action} data-action={entry.action}>
                  {ACTION_LABEL[entry.action]}
                </span>
                <span className={styles.source}>{entry.contact_name || '联系人'}</span>
                <time>{contactTime(entry.created_at_ms)}</time>
              </div>
              {entry.action !== 'create' && (
                <div className={styles.block}>
                  <small>原文</small>
                  <p>
                    {entry.original_category && <strong>{entry.original_category}：</strong>}
                    {entry.original_content}
                  </p>
                </div>
              )}
              {changed && (
                <div className={styles.block} data-state="changed">
                  <small>原条目已变化 · 当前</small>
                  <p>
                    {entry.current ? (
                      <>
                        <strong>{entry.current.category}：</strong>
                        {entry.current.content}
                      </>
                    ) : (
                      '已删除'
                    )}
                  </p>
                </div>
              )}
              {entry.action !== 'delete' && !draft && (
                <div className={styles.block} data-state="proposed">
                  <small>建议</small>
                  <p>
                    <strong>{entry.proposed_category}：</strong>
                    {entry.proposed_content}
                  </p>
                </div>
              )}
              <p className={styles.reason}>理由：{entry.reason}</p>
              {draft ? (
                <div className={styles.editor}>
                  <TextInput
                    aria-label="分类"
                    placeholder="分类"
                    value={draft.category}
                    onChange={(event) => setEditing({ ...draft, category: event.currentTarget.value })}
                  />
                  <textarea
                    aria-label="正文"
                    placeholder="正文"
                    value={draft.content}
                    onChange={(event) => setEditing({ ...draft, content: event.currentTarget.value })}
                  />
                  <div className={styles.actions}>
                    <Button size="small" variant="text" onClick={() => setEditing(null)}>
                      取消
                    </Button>
                    <Button
                      size="small"
                      variant="primary"
                      disabled={busy || !draft.category.trim() || !draft.content.trim()}
                      onClick={() =>
                        void resolve(entry, {
                          type: 'approve_edited',
                          category: draft.category.trim(),
                          content: draft.content.trim(),
                        })
                      }
                    >
                      保存并批准
                    </Button>
                  </div>
                </div>
              ) : (
                <div className={styles.actions}>
                  <Button size="small" variant="text" disabled={busy} onClick={() => void resolve(entry, { type: 'reject' })}>
                    驳回
                  </Button>
                  {entry.action !== 'delete' && (
                    <Button
                      size="small"
                      disabled={busy}
                      onClick={() =>
                        setEditing({
                          request_id: entry.request_id,
                          category: entry.proposed_category ?? '',
                          content: entry.proposed_content ?? '',
                        })
                      }
                    >
                      修改后批准
                    </Button>
                  )}
                  <Button
                    size="small"
                    variant="primary"
                    disabled={busy || changed}
                    title={changed ? '原条目已变化，不能直接批准' : undefined}
                    onClick={() => void resolve(entry, { type: 'approve' })}
                  >
                    批准
                  </Button>
                </div>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
});
