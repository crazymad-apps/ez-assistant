import { Checkbox } from '../../components/Checkbox';
import { observer } from 'mobx-react-lite';
import { runInAction } from 'mobx';
import { useEffect, useState } from 'react';
import type { AssistantSnapshot, PrepareDeleteAssistantResult } from '@ez-assistant/protocol';
import { Button } from '../../components/Button';
import { Dialog } from '../../components/Dialog';
import { Icon } from '../../components/Icon';
import { useRootStore } from '../../stores/RootStoreContext';
import { failureMessage } from './AssistantStore';
import { platformName } from './AssistantInfoPanel/ChannelsSection/display';
import { CreateGroupDialog, DissolveGroupDialog } from './GroupDialogs';
import styles from './assistant.module.scss';

export const AssistantDialogs = observer(function AssistantDialogs() {
  const { assistants } = useRootStore();
  const dialog = assistants.dialog;
  if (!dialog) return null;
  if (dialog.kind === 'create_group') return <CreateGroupDialog />;
  if (dialog.kind === 'dissolve_group') {
    const group = assistants.groups.find(dialog.id);
    return group ? <DissolveGroupDialog key={group.group_id} group={group} /> : null;
  }
  const item = assistants.items.find((i) => i.assistant_id === dialog.id);
  return item ? <DeleteDialog key={item.assistant_id} item={item} /> : null;
});

const DeleteDialog = observer(function DeleteDialog({ item }: { item: AssistantSnapshot }) {
  const { assistants } = useRootStore();
  const client = assistants.client;
  const [impact, setImpact] = useState<PrepareDeleteAssistantResult | null>(null);
  const [error, setError] = useState('');
  const [busy, setBusy] = useState(false);
  const [reload, setReload] = useState(0);
  const id = item.assistant_id;
  useEffect(() => {
    setImpact(null);
    if (!client) return;
    const ac = new AbortController();
    void client
      .command({ type: 'prepare_delete_assistant', payload: { assistant_id: id } }, { signal: ac.signal })
      .then((r) => {
        if (!ac.signal.aborted) setImpact(r.payload);
      })
      .catch((cause) => {
        if (!ac.signal.aborted) setError(failureMessage(cause));
      });
    return () => ac.abort();
  }, [id, client, reload]);
  async function confirm() {
    if (!client || !impact || busy) return;
    const refresh = () => {
      setImpact(null);
      setError('信息已更新，请再次确认');
      setReload((n) => n + 1);
    };
    if (Date.now() >= impact.expires_at_ms) {
      refresh();
      return;
    }
    setBusy(true);
    setError('');
    try {
      await client.command({
        type: 'delete_assistant',
        payload: { assistant_id: id, confirmation_token: impact.confirmation_token },
      });
      if (assistants.client !== client) return;
      assistants.remove(id, false);
      runInAction(() => {
        assistants.notice = '已删除' + item.name;
      });
      assistants.openDialog(null);
      await assistants.list();
    } catch (cause) {
      if (
        Date.now() >= impact.expires_at_ms ||
        (cause instanceof Error && 'code' in cause && String(cause.code).includes('confirmation'))
      )
        refresh();
      else setError(failureMessage(cause));
    } finally {
      setBusy(false);
    }
  }
  const close = () => {
    if (!busy) assistants.openDialog(null);
  };
  return (
    <Dialog
      aria_label="删除助理"
      backdrop_class_name={styles.backdrop}
      dialog_class_name={styles.dialog}
      on_close={close}
      dismissible={!busy}
    >
      <h2>删除助理「{item.name}」？</h2>
      {impact ? (
        <div>
          {impact.impact.has_active_work && <p>正在进行的工作将被停止。</p>}
          <p>
            将删除 {impact.impact.message_count} 条私聊记录和 {impact.impact.file_count} 个文件。
          </p>
          <p>将删除该助理的工作会话和私有文件。</p>
          {impact.impact.schedule_count > 0 && <p>将取消并删除 {impact.impact.schedule_count} 个定时计划。</p>}
          {impact.impact.reporting_schedule_count > 0 && (
            <p>你在定时任务页建立的 {impact.impact.reporting_schedule_count} 个计划以该助理为汇报目标，将改为不汇报。</p>
          )}
          {impact.impact.channels.map((platform) => (
            <p key={platform}>
              将断开{platformName[platform]}连接；{platformName[platform]}里已有的聊天记录不受影响。
            </p>
          ))}
          {impact.impact.contact_count > 0 && (
            <p>将删除 {impact.impact.contact_count} 位联系人的接待记录与相关会话。</p>
          )}
          {impact.impact.confirmation_count > 0 && (
            <p>将清空 {impact.impact.confirmation_count} 项待确认事项。</p>
          )}
          <p>共享的项目目录和文件不会被删除。</p>
        </div>
      ) : (
        <p role="status">正在读取影响范围…</p>
      )}
      {error && (
        <p role="alert">
          {error}
          {!impact && <button onClick={() => setReload((n) => n + 1)}>重试</button>}
        </p>
      )}
      <footer>
        <Button disabled={busy} onClick={close}>
          取消
        </Button>
        <Button disabled={!impact || busy || !client} variant="danger" onClick={() => void confirm()}>
          {busy ? '正在删除…' : '确认删除'}
        </Button>
      </footer>
    </Dialog>
  );
});

export interface AllowlistGroupProps {
  title: string;
  empty: string;
  selected: string[];
  options: { name: string; label: string; note?: string; disabled?: boolean }[];
  onChange: (next: string[]) => void;
  /** 可选：限制允许开启的名称集合（如接待权限受助理白名单约束）；未在其中的项显示为不可开启。 */
  permitted?: string[];
  disallowed_note?: string;
}

/** 一组按名称勾选的白名单；已选但当前不存在的项保留显示为“当前不可用”，便于取消。 */
export function AllowlistGroup({
  title,
  empty,
  selected,
  options,
  onChange,
  permitted,
  disallowed_note = '助理未开启',
}: AllowlistGroupProps) {
  const rows: { name: string; label: string; note?: string; disabled?: boolean }[] = options.map((row) => {
    const disallowed = permitted !== undefined && !permitted.includes(row.name);
    const note = disallowed ? [row.note, disallowed_note].filter(Boolean).join(' · ') : row.note;
    return { ...row, note, disabled: row.disabled || disallowed };
  });
  for (const name of selected) {
    if (permitted !== undefined && !permitted.includes(name)) continue;
    if (!rows.some((row) => row.name === name)) rows.push({ name, label: name, note: '当前不可用' });
  }
  const effective_selected = permitted !== undefined ? selected.filter((name) => permitted.includes(name)) : selected;
  return (
    <details className={styles.mcp_options}>
      <summary>
        <span>{title}</span>
        <small>已选 {effective_selected.length} 项</small>
        <Icon name="chevron-down" size={15} />
      </summary>
      <div className={styles.choices}>
        {rows.map((row) => {
          const checked = !row.disabled && selected.includes(row.name);
          return (
            <label key={row.name} data-disabled={row.disabled ? 'true' : undefined}>
              <Checkbox
                checked={checked}
                disabled={row.disabled}
                onChange={() => {
                  if (row.disabled) return;
                  onChange(checked ? selected.filter((name) => name !== row.name) : [...selected, row.name]);
                }}
              />
              <span>{row.label}</span>
              <small>{row.note ?? ''}</small>
            </label>
          );
        })}
        {!rows.length && <small className={styles.empty_choice}>{empty}</small>}
      </div>
    </details>
  );
}
