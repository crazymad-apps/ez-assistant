import { useCallback, useEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantListItem, ScheduleExecutionSummary, ScheduleOwner, ScheduleSnapshot } from '@ez-assistant/protocol';
import { Button } from '../../../components/Button';
import { ContextMenu, type ContextMenuLocation } from '../../../components/ContextMenu';
import { Dialog } from '../../../components/Dialog';
import { InlineIconButton } from '../../../components/InlineIconButton';
import { useRootStore } from '../../../stores/RootStoreContext';
import { Icon } from '../../../components/Icon';
import { deviceTime, executionReason, executionStatus, ruleLabel } from '../../schedules/SchedulesPage/display';
import { failureMessage } from '../AssistantStore';
import dialogStyles from '../assistant.module.scss';
import styles from './index.module.scss';

export type Plan = { plan: ScheduleSnapshot; last: ScheduleExecutionSummary | null };

function pad(n: number) {
  return String(n).padStart(2, '0');
}

/** 「今天 16:00」「明天 09:00」「11月30日 10:00」，非今年带年份。 */
function friendlyDay(year: number, month: number, day: number, time: string) {
  const today = new Date();
  const target = new Date(year, month - 1, day);
  const start = new Date(today.getFullYear(), today.getMonth(), today.getDate());
  const diff = Math.round((target.getTime() - start.getTime()) / 86_400_000);
  if (diff === 0) return '今天 ' + time;
  if (diff === 1) return '明天 ' + time;
  if (diff === -1) return '昨天 ' + time;
  return (year === today.getFullYear() ? '' : year + '年') + month + '月' + day + '日 ' + time;
}

/** 下次运行时间由执行设备按自身时区生成（YYYY-MM-DD HH:MM），只换写法不换时区。 */
function nextText(plan: ScheduleSnapshot) {
  if (!plan.next_run_at) return '';
  const text = deviceTime(plan.next_run_at);
  const match = /^(\d{4})-(\d{2})-(\d{2}) (\d{2}:\d{2})/.exec(text);
  return match ? friendlyDay(Number(match[1]), Number(match[2]), Number(match[3]), match[4]) : text;
}

function lastText(last: ScheduleExecutionSummary) {
  const at = new Date(last.finished_at_ms ?? last.accepted_at_ms);
  return '上次' + executionStatus[last.status] + ' · '
    + friendlyDay(at.getFullYear(), at.getMonth() + 1, at.getDate(), pad(at.getHours()) + ':' + pad(at.getMinutes()));
}

/**
 * 已结束的一次性计划：已触发过，或启用但已没有下次时间（错过）；正在执行的仍然显示。
 * 暂停的一次性计划保留，主人可能还要恢复它。
 */
export function finishedOnce({ plan, last }: Plan) {
  if (plan.settings.rule.type !== 'once' || last?.status === 'running') return false;
  return plan.once_triggered || (plan.settings.enabled && !plan.next_run_at);
}

type Tone = 'success' | 'danger' | 'active' | 'muted';

function lastTone(last: ScheduleExecutionSummary): Tone {
  switch (last.status) {
    case 'succeeded': return 'success';
    case 'running': return 'active';
    case 'failed':
    case 'timed_out':
    case 'outcome_unknown':
    case 'cleanup_unconfirmed': return 'danger';
    default: return 'muted';
  }
}

/**
 * 这位助理的定时计划：可暂停、恢复或删除；修改内容需通过聊天交代给助理。
 * 没有计划变化事件，展开、操作之后和私聊有新消息时重读。
 */
export const SchedulesSection = observer(function SchedulesSection({ item }: { item: AssistantListItem }) {
  const { assistants: store } = useRootStore();
  const id = item.assistant_id;
  const latest = store.chat(id).messages.at(-1)?.sequence;
  return (
    <section className={styles.section} aria-label="定时计划">
      <PlanList owner={{ kind: 'assistant', assistant_id: id }} refresh={latest} text={ASSISTANT_TEXT} />
    </section>
  );
});

export type PlanListText = {
  /** 「计划」或「任务」，用于菜单与删除确认。 */
  noun: string;
  title: string;
  empty: string;
  note: string;
  removed: string;
};

const ASSISTANT_TEXT: PlanListText = {
  noun: '计划',
  title: '定时计划',
  empty: '助理还没有安排定时计划',
  note: '要修改计划，请直接告诉助理。',
  removed: '助理不会再按此计划跟进。',
};

/**
 * 某一归属下仍会执行的计划列表（助理的计划、某位联系人的定时任务），可暂停、恢复与删除。
 * `refresh` 变化时重读；调用方提供外层容器。
 */
export const PlanList = observer(function PlanList({
  owner,
  refresh,
  text,
}: {
  owner: ScheduleOwner;
  refresh?: unknown;
  text: PlanListText;
}) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const owner_key = JSON.stringify(owner);
  const [plans, setPlans] = useState<Plan[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [action_error, setActionError] = useState('');
  const [busy, setBusy] = useState<string | null>(null);
  const [menu, setMenu] = useState<{ plan: ScheduleSnapshot; location: ContextMenuLocation } | null>(null);
  const [confirm, setConfirm] = useState<ScheduleSnapshot | null>(null);
  const request = useRef(0);
  const load = useCallback(async () => {
    if (!client) return;
    const token = ++request.current;
    setLoading(true);
    setError('');
    try {
      const listed = await client.command({
        type: 'list_schedules',
        payload: { owner: JSON.parse(owner_key) as ScheduleOwner, page: { offset: 0, limit: 50 } },
      });
      const rows = await Promise.all(
        listed.payload.schedules
          .filter((plan) => !plan.deleting)
          .map(async (plan) => {
            const history = await client.command({
              type: 'list_schedule_executions',
              payload: { schedule_id: plan.schedule_id, page: { offset: 0, limit: 1 } },
            });
            return { plan, last: history.payload.executions[0] ?? null };
          }),
      );
      if (token !== request.current) return;
      // 右侧栏只列仍会执行的计划；已结束的一次性计划在定时任务页查看记录。
      const active = rows.filter((row) => !finishedOnce(row));
      // 下次运行时间早的在前，已暂停的排在后面。
      active.sort((a, b) => {
        const paused = Number(!a.plan.settings.enabled) - Number(!b.plan.settings.enabled);
        if (paused) return paused;
        return (a.plan.next_run_at ?? '9999').localeCompare(b.plan.next_run_at ?? '9999');
      });
      setPlans(active);
    } catch (cause) {
      if (token === request.current) setError(failureMessage(cause));
    } finally {
      if (token === request.current) setLoading(false);
    }
  }, [client, owner_key]);
  useEffect(() => {
    void load();
  }, [load, refresh]);
  async function setEnabled(plan: ScheduleSnapshot, enabled: boolean) {
    if (!client || busy) return;
    setBusy(plan.schedule_id);
    setActionError('');
    try {
      await client.command({ type: 'set_schedule_enabled', payload: { schedule_id: plan.schedule_id, enabled } });
      await load();
    } catch (cause) {
      setActionError(failureMessage(cause));
    } finally {
      setBusy(null);
    }
  }
  async function remove(plan: ScheduleSnapshot) {
    if (!client || busy) return;
    setBusy(plan.schedule_id);
    setActionError('');
    try {
      await client.command({ type: 'delete_schedule', payload: { schedule_id: plan.schedule_id } });
      setConfirm(null);
      await load();
    } catch (cause) {
      setConfirm(null);
      setActionError(failureMessage(cause));
      await load();
    } finally {
      setBusy(null);
    }
  }
  return (
    <>
      <header className={styles.section_header}>
        <h3>{text.title}{plans.length ? ' (' + plans.length + ')' : ''}</h3>
      </header>
      {error ? (
        <p role="alert" className={styles.error}>
          加载失败 ·{' '}
          <button type="button" className={styles.link} onClick={() => void load()}>
            重试
          </button>
        </p>
      ) : loading && !plans.length ? (
        <div className={styles.skeleton} role="status" aria-label={'正在读取' + text.title} />
      ) : !plans.length ? (
        <p className={styles.muted}>{text.empty}</p>
      ) : (
        <ul className={styles.plans}>
          {plans.map(({ plan, last }) => {
            const enabled = plan.settings.enabled;
            const next = enabled ? nextText(plan) : '';
            const openMenu = (location: ContextMenuLocation) => setMenu({ plan, location });
            return (
              <li
                key={plan.schedule_id}
                className={styles.plan}
                data-paused={!enabled || undefined}
                onContextMenu={(event) => {
                  event.preventDefault();
                  openMenu({ x: event.clientX, y: event.clientY });
                }}
              >
                <span className={styles.plan_icon} aria-hidden="true">
                  <Icon name={enabled ? 'clock' : 'pause'} size={14} />
                </span>
                <div className={styles.plan_body}>
                  <div className={styles.plan_title}>
                    <span title={plan.settings.name}>{plan.settings.name}</span>
                    {!enabled && <small className={styles.plan_badge}>已暂停</small>}
                  </div>
                  <p className={styles.plan_rule}>
                    {ruleLabel(plan.settings.rule)}
                    {next && <> · 下次 {next}</>}
                  </p>
                  {last ? (
                    <p className={styles.plan_last} data-tone={lastTone(last)}>
                      <i aria-hidden="true" />
                      {lastText(last)}
                    </p>
                  ) : (
                    <p className={styles.plan_last} data-tone="muted">尚未执行</p>
                  )}
                  {plan.blocked_reason && (
                    <p className={styles.warning}>{executionReason[plan.blocked_reason]}</p>
                  )}
                </div>
                <InlineIconButton
                  className={styles.plan_more}
                  icon="more"
                  label={'更多操作 ' + plan.settings.name}
                  disabled={!client || busy !== null}
                  title={client ? undefined : '连接不可用'}
                  onClick={(event) => {
                    const bounds = event.currentTarget.getBoundingClientRect();
                    openMenu({ x: bounds.right - 120, y: bounds.bottom + 4 });
                  }}
                />
              </li>
            );
          })}
        </ul>
      )}
      {action_error && (
        <p role="alert" className={styles.error}>
          {action_error}
        </p>
      )}
      {plans.length > 0 && <p className={styles.note}>{text.note}</p>}
      {menu && (
        <ContextMenu
          aria_label={text.noun + '操作'}
          location={menu.location}
          on_close={() => setMenu(null)}
          items={[
            {
              label: (menu.plan.settings.enabled ? '暂停' : '恢复') + text.noun,
              disabled: !client,
              on_select: () => void setEnabled(menu.plan, !menu.plan.settings.enabled),
            },
            { label: '删除' + text.noun, disabled: !client, on_select: () => setConfirm(menu.plan) },
          ]}
        />
      )}
      {confirm && (
        <Dialog
          aria_label={'删除' + text.noun}
          backdrop_class_name={dialogStyles.backdrop}
          dialog_class_name={dialogStyles.dialog}
          on_close={() => busy === null && setConfirm(null)}
          dismissible={busy === null}
        >
          <h2>删除{text.noun}「{confirm.settings.name}」？</h2>
          <p>{text.removed}</p>
          <footer>
            <Button disabled={busy !== null} onClick={() => setConfirm(null)}>
              取消
            </Button>
            <Button variant="danger" disabled={busy !== null || !client} onClick={() => void remove(confirm)}>
              {busy ? '正在删除…' : '删除'}
            </Button>
          </footer>
        </Dialog>
      )}
    </>
  );
});
