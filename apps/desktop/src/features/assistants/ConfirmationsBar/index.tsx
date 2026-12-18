import { useCallback, useEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type {
  AssistantConfirmationAction,
  AssistantConfirmationFile,
  AssistantConfirmationSnapshot,
} from '@ez-assistant/protocol';
import { Button } from '../../../components/Button';
import { Collapse } from '../../../components/Collapse';
import { ComposerAttachmentDetail, formatBytes } from '../../../components/ComposerAttachmentDetail';
import { Icon } from '../../../components/Icon';
import { PresenceBoundary } from '../../../components/Presence';
import { TextInput } from '../../../components/TextInput';
import type { AttachmentPreview } from '../../../native-bridge/nativeResource';
import { previewBlob } from '../../../runtime-client/ClientResources';
import { useRootStore } from '../../../stores/RootStoreContext';
import { platformName } from '../AssistantInfoPanel/ChannelsSection/display';
import { assistantPath, failureMessage } from '../AssistantStore';
import styles from './index.module.scss';

type ItemDraft = {
  /** 委托放行时可选附给主控的补充说明。 */
  note: string;
  /** 交付编辑模式开关与编辑后的正文。 */
  editing: boolean;
  text: string;
  /** 交付拒绝时打开的原因输入区与原因正文。 */
  rejecting: boolean;
  reason: string;
};

/** 定时任务与订阅的新建、修改确认：正文只有这个标题之后的部分可以修改，修改后批准时只替换这一段。 */
type EditablePart = { marker: string; noun: string; optional: boolean };
const SCHEDULE_PART: EditablePart = { marker: '每次要做的事：\n', noun: '每次要做的事', optional: false };
const SUBSCRIPTION_PART: EditablePart = { marker: '处理说明：\n', noun: '处理说明', optional: true };

/** 订阅的事件消息（交付）与定时结果一样整段修改，不在此列。 */
function editablePart(item: AssistantConfirmationSnapshot): EditablePart | null {
  if (item.purpose === 'schedule') return SCHEDULE_PART;
  return item.purpose === 'subscription' && item.kind === 'delegation' ? SUBSCRIPTION_PART : null;
}

function partText(message: string, { marker }: EditablePart) {
  const at = message.indexOf(marker);
  return at < 0 ? '' : message.slice(at + marker.length);
}

/** 可修改部分之前的名称等内容，编辑时保持只读展示。 */
function partLead(message: string, { marker }: EditablePart) {
  const at = message.indexOf(marker);
  return (at < 0 ? message : message.slice(0, at)).trimEnd();
}

function emptyDraft(item: AssistantConfirmationSnapshot): ItemDraft {
  const part = editablePart(item);
  const text = part ? partText(item.message, part) : item.message;
  return { note: '', editing: false, text, rejecting: false, reason: '' };
}

function formatExpiry(ms: number) {
  return new Date(ms).toLocaleString('zh-CN', {
    month: 'numeric',
    day: 'numeric',
    hour: '2-digit',
    minute: '2-digit',
  });
}

/** 卡片标签：按用途区分；旧 Runtime 不带用途时按委托、交付显示。 */
function tagLabel(item: AssistantConfirmationSnapshot) {
  switch (item.purpose) {
    case 'work':
      return '要办理';
    case 'ask':
      return '要询问你';
    case 'work_result':
      return '后台工作';
    case 'owner_reply':
      return '你的答复';
    case 'schedule':
      return '定时任务';
    case 'subscription':
      return '订阅';
    default:
      return item.kind === 'delegation' ? '委托' : '交付';
  }
}

function summaryText(items: AssistantConfirmationSnapshot[]) {
  const first = items[0];
  if (!first) return '';
  const lead =
    first.purpose === 'schedule'
      ? `${first.contact_name}的定时任务`
      : first.purpose === 'subscription'
      ? `${first.contact_name}的订阅`
      : first.kind === 'delegation'
      ? `${first.contact_name}的委托`
      : first.purpose === 'work_result'
        ? `${first.contact_name}的后台工作结果`
        : `发给${first.contact_name}的交付`;
  return items.length === 1 ? lead : `${lead}等 ${items.length} 项`;
}

/**
 * 助理私聊上方的「待确认」区：展示等待主人审核的联系人委托与主控交付。
 * 列表权威状态由运行中的 Runtime 内存维护，收到 `assistant_confirmations_changed` 或操作完成后重读。
 */
export const ConfirmationsBar = observer(function ConfirmationsBar({ assistant_id }: { assistant_id: string }) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const revision = store.confirmation_revisions[assistant_id] ?? 0;
  const [items, setItems] = useState<AssistantConfirmationSnapshot[]>([]);
  const [open, setOpen] = useState(false);
  const [error, setError] = useState('');
  const [feedback, setFeedback] = useState('');
  const [busy_id, setBusyId] = useState<string | null>(null);
  const [drafts, setDrafts] = useState<Record<string, ItemDraft>>({});
  const request = useRef(0);

  const load = useCallback(async () => {
    if (!client) return;
    const token = ++request.current;
    setError('');
    try {
      const { payload } = await client.command({
        type: 'list_assistant_confirmations',
        payload: { assistant_id },
      });
      if (token !== request.current) return;
      const next = payload.confirmations;
      setItems(next);
      setDrafts((previous) => {
        const retained: Record<string, ItemDraft> = {};
        for (const item of next) {
          if (previous[item.confirmation_id]) retained[item.confirmation_id] = previous[item.confirmation_id];
        }
        return retained;
      });
      if (!next.length) setOpen(false);
    } catch (cause) {
      if (token === request.current) setError(failureMessage(cause));
    }
  }, [client, assistant_id]);

  useEffect(() => {
    setItems([]);
    setDrafts({});
    setOpen(false);
    setError('');
    setFeedback('');
    setBusyId(null);
  }, [assistant_id]);

  useEffect(() => {
    void load();
  }, [load, revision]);

  function getDraft(item: AssistantConfirmationSnapshot) {
    return drafts[item.confirmation_id] ?? emptyDraft(item);
  }

  function updateDraft(item: AssistantConfirmationSnapshot, patch: Partial<ItemDraft>) {
    setDrafts((previous) => ({
      ...previous,
      [item.confirmation_id]: { ...(previous[item.confirmation_id] ?? emptyDraft(item)), ...patch },
    }));
  }

  async function resolve(item: AssistantConfirmationSnapshot, action: AssistantConfirmationAction) {
    if (!client || busy_id) return;
    setBusyId(item.confirmation_id);
    setFeedback('');
    setError('');
    try {
      const { payload } = await client.command({
        type: 'resolve_assistant_confirmation',
        payload: { confirmation_id: item.confirmation_id, action },
      });
      if (payload.outcome === 'attachment_changed') {
        setFeedback('附件在提交后已变更，本次未送达，已通知发送方重新提交。');
      }
    } catch (cause) {
      setFeedback(failureMessage(cause));
    } finally {
      setBusyId(null);
      await load();
    }
  }

  if (!items.length && !error && !feedback) return null;

  return (
    <section className={styles.bar} aria-label="待确认">
      {items.length > 0 && (
        <button
          type="button"
          className={styles.toggle}
          aria-expanded={open}
          onClick={() => setOpen((current) => !current)}
        >
          <span className={styles.toggle_lead}>
            <Icon name="shield" size={15} />
            <span className={styles.title}>待确认</span>
            <span className={styles.badge} aria-label={`${items.length} 项待确认`}>
              {items.length}
            </span>
            {!open && <span className={styles.summary}>{summaryText(items)}</span>}
          </span>
          <Icon name={open ? 'chevron-up' : 'chevron-down'} size={15} />
        </button>
      )}
      {error && (
        <p role="alert" className={styles.notice_error}>
          <span>待确认加载失败：{error}</span>
          <button type="button" className={styles.inline_action} onClick={() => void load()}>
            重试
          </button>
        </p>
      )}
      {feedback && (
        <p role="status" className={styles.notice_status}>
          <span>{feedback}</span>
          <button
            type="button"
            className={styles.inline_action}
            aria-label="关闭提示"
            onClick={() => setFeedback('')}
          >
            知道了
          </button>
        </p>
      )}
      {items.length > 0 && (
        <Collapse open={open}>
          <div className={styles.list}>
            {items.map((item) => {
              const draft = getDraft(item);
              const busy = busy_id === item.confirmation_id;
              const disabled = !client || busy_id !== null;
              const part = editablePart(item);
              const is_delegation = item.kind === 'delegation' && !part;
              const edited_empty = draft.editing && !draft.text.trim() && item.files.length === 0;
              return (
                <article key={item.confirmation_id} className={styles.card} data-kind={item.kind}>
                  <header className={styles.card_head}>
                    <span className={styles.kind_tag} data-kind={item.kind}>
                      {tagLabel(item)}
                    </span>
                    <strong className={styles.contact}>{item.contact_name}</strong>
                    <span className={styles.platform}>{platformName[item.platform]}</span>
                    <span className={styles.expiry}>
                      <Icon name="clock" size={13} />
                      <span>到期 {formatExpiry(item.expires_at_ms)}</span>
                    </span>
                  </header>

                  {part && draft.editing ? (
                    <>
                      <p className={styles.message}>{partLead(item.message, part)}</p>
                      <textarea
                        className={styles.edit_area}
                        aria-label={`修改${part.noun}`}
                        placeholder={`请输入${part.noun}`}
                        rows={3}
                        disabled={disabled}
                        value={draft.text}
                        onChange={(event) => updateDraft(item, { text: event.target.value })}
                      />
                    </>
                  ) : !is_delegation && draft.editing ? (
                    <textarea
                      className={styles.edit_area}
                      aria-label="修改交付内容"
                      placeholder="请输入要交付给联系人的内容"
                      rows={3}
                      disabled={disabled}
                      value={draft.text}
                      onChange={(event) => updateDraft(item, { text: event.target.value })}
                    />
                  ) : (
                    item.message && <p className={styles.message}>{item.message}</p>
                  )}

                  {item.files.length > 0 && (
                    <ul className={styles.files} aria-label="随附文件">
                      {item.files.map((file, index) => (
                        <ConfirmationFileItem
                          key={`${item.confirmation_id}-${index}-${file.original_name}`}
                          assistant_id={assistant_id}
                          confirmation_id={item.confirmation_id}
                          file={file}
                          index={index}
                        />
                      ))}
                    </ul>
                  )}

                  {part ? (
                    <div className={styles.buttons}>
                      <Button
                        size="small"
                        variant="primary"
                        disabled={disabled || (draft.editing && !part.optional && !draft.text.trim())}
                        onClick={() =>
                          void resolve(
                            item,
                            draft.editing ? { type: 'send', text: draft.text.trim() } : { type: 'approve' },
                          )
                        }
                      >
                        {busy ? '处理中…' : draft.editing ? '修改后同意' : '同意'}
                      </Button>
                      <Button
                        size="small"
                        disabled={disabled}
                        onClick={() =>
                          updateDraft(item, {
                            editing: !draft.editing,
                            text: partText(item.message, part),
                          })
                        }
                      >
                        {draft.editing ? '取消修改' : '修改'}
                      </Button>
                      <Button
                        size="small"
                        disabled={disabled}
                        onClick={() => void resolve(item, { type: 'reject' })}
                      >
                        拒绝
                      </Button>
                    </div>
                  ) : is_delegation ? (
                    <div className={styles.controls}>
                      <TextInput
                        className={styles.note_input}
                        aria-label="补充说明"
                        placeholder="给助理的补充说明（可选）"
                        disabled={disabled}
                        value={draft.note}
                        onChange={(event) => updateDraft(item, { note: event.target.value })}
                      />
                      <div className={styles.buttons}>
                        <Button
                          size="small"
                          variant="primary"
                          disabled={disabled}
                          onClick={() => {
                            const note = draft.note.trim();
                            void resolve(item, note ? { type: 'approve', note } : { type: 'approve' });
                          }}
                        >
                          {busy ? '处理中…' : '同意'}
                        </Button>
                        <Button
                          size="small"
                          disabled={disabled}
                          onClick={() => void resolve(item, { type: 'reject' })}
                        >
                          拒绝
                        </Button>
                      </div>
                    </div>
                  ) : draft.rejecting ? (
                    <div className={styles.controls}>
                      <TextInput
                        className={styles.note_input}
                        aria-label="拒绝原因"
                        placeholder="告诉助理拒绝原因，方便修改后重新交付（可选）"
                        disabled={disabled}
                        value={draft.reason}
                        onChange={(event) => updateDraft(item, { reason: event.target.value })}
                      />
                      <div className={styles.buttons}>
                        <Button
                          size="small"
                          variant="danger"
                          disabled={disabled}
                          onClick={() => {
                            const reason = draft.reason.trim();
                            void resolve(item, reason ? { type: 'reject', reason } : { type: 'reject' });
                          }}
                        >
                          {busy ? '处理中…' : '确认拒绝'}
                        </Button>
                        <Button
                          size="small"
                          disabled={disabled}
                          onClick={() => updateDraft(item, { rejecting: false })}
                        >
                          取消
                        </Button>
                      </div>
                    </div>
                  ) : (
                    <div className={styles.buttons}>
                      <Button
                        size="small"
                        variant="primary"
                        disabled={disabled || edited_empty}
                        onClick={() =>
                          void resolve(
                            item,
                            draft.editing ? { type: 'send', text: draft.text } : { type: 'send' },
                          )
                        }
                      >
                        {busy ? '处理中…' : draft.editing ? '发送修改' : '发送'}
                      </Button>
                      <Button
                        size="small"
                        disabled={disabled}
                        onClick={() =>
                          updateDraft(item, {
                            editing: !draft.editing,
                            text: draft.editing ? item.message : draft.text,
                          })
                        }
                      >
                        {draft.editing ? '取消编辑' : '编辑'}
                      </Button>
                      <Button
                        size="small"
                        disabled={disabled}
                        onClick={() => updateDraft(item, { rejecting: true, editing: false })}
                      >
                        拒绝
                      </Button>
                    </div>
                  )}
                </article>
              );
            })}
          </div>
        </Collapse>
      )}
    </section>
  );
});

const ConfirmationFileItem = observer(function ConfirmationFileItem({
  assistant_id,
  confirmation_id,
  file,
  index,
}: {
  assistant_id: string;
  confirmation_id: string;
  file: AssistantConfirmationFile;
  index: number;
}) {
  const root = useRootStore();
  const client = root.assistants.client;
  const path = `${assistantPath(assistant_id)}/confirmations/${encodeURIComponent(confirmation_id)}/files/${index}`;
  const [preview_open, setPreviewOpen] = useState(false);
  const [download_error, setDownloadError] = useState('');

  const loadPreview = useCallback(
    async (signal: AbortSignal): Promise<AttachmentPreview> => {
      if (!client) throw new Error('Runtime 尚未连接。');
      return client.resource(`${path}/preview`, { signal }, async (response) => previewBlob(await response.blob()));
    },
    [client, path],
  );

  function download() {
    setDownloadError('');
    void root.local_files
      .download(`${path}/download`, file.original_name)
      .catch((cause) => setDownloadError(failureMessage(cause)));
  }

  return (
    <li className={styles.file_item}>
      <button
        type="button"
        className={styles.file_preview}
        disabled={!client}
        title={file.original_name}
        aria-label={`预览 ${file.original_name}`}
        onClick={() => setPreviewOpen(true)}
      >
        <Icon name="paperclip" size={14} />
        <span className={styles.file_name}>{file.original_name}</span>
        <small>{formatBytes(file.size_bytes)}</small>
      </button>
      <Button
        size="small"
        variant="text"
        disabled={!client}
        aria-label={`下载 ${file.original_name}`}
        onClick={download}
      >
        下载
      </Button>
      {download_error && (
        <small role="status" className={styles.file_error}>
          {download_error}
        </small>
      )}
      <PresenceBoundary present={preview_open}>
        {preview_open && (
          <ComposerAttachmentDetail
            name={file.original_name}
            size_bytes={file.size_bytes}
            media_type={file.media_type}
            load_preview={loadPreview}
            on_close={() => setPreviewOpen(false)}
            on_download={download}
          />
        )}
      </PresenceBoundary>
    </li>
  );
});
