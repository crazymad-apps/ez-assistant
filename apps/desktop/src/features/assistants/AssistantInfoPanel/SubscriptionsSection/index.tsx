import { useCallback, useEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantListItem, SubscriptionCredentials, SubscriptionSnapshot } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { ContextMenu, type ContextMenuLocation } from '../../../../components/ContextMenu';
import { Dialog } from '../../../../components/Dialog';
import { Icon } from '../../../../components/Icon';
import { InlineIconButton } from '../../../../components/InlineIconButton';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { failureMessage } from '../../AssistantStore';
import dialogStyles from '../../assistant.module.scss';
import panelStyles from '../index.module.scss';
import { CredentialsDialog } from './CredentialsDialog';
import { SubscriptionDialog, type SubscriptionDraft } from './SubscriptionDialog';

function eventTime(ms: number) {
  return new Date(ms).toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' });
}

/** 目标为助理本身的订阅。 */
export function SubscriptionsSection({ item }: { item: AssistantListItem }) {
  return (
    <section className={panelStyles.section} aria-label="订阅">
      <SubscriptionList assistant_id={item.assistant_id} empty="本机程序可以通过订阅把事件推送给助理" />
    </section>
  );
}

type OpenDialog =
  | { kind: 'form'; subscription: SubscriptionSnapshot | null }
  | { kind: 'reset' | 'delete'; subscription: SubscriptionSnapshot }
  /** 地址与令牌只留在组件内，关闭弹窗即清除。 */
  | { kind: 'credentials'; credentials: SubscriptionCredentials };

/**
 * 同一目标（助理，或某位联系人、某个群）的订阅列表与全部管理操作，目标由所在位置决定。
 * 列表是 Host 投影，收到订阅、渠道或联系人变化后重读；调用方提供外层容器。
 */
export const SubscriptionList = observer(function SubscriptionList({
  assistant_id,
  contact_id,
  empty,
}: {
  assistant_id: string;
  contact_id?: string;
  empty: string;
}) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  // 接待设置变化会影响“接待不可用”的显示。
  const revision = [store.subscription_revisions, store.channel_revisions, store.contact_revisions]
    .map((revisions) => revisions[assistant_id] ?? 0)
    .join('-');
  const [items, setItems] = useState<SubscriptionSnapshot[] | null>(null);
  const [error, setError] = useState('');
  const [action_error, setActionError] = useState('');
  const [busy, setBusy] = useState(false);
  const [menu, setMenu] = useState<{ subscription: SubscriptionSnapshot; location: ContextMenuLocation } | null>(null);
  const [dialog, setDialog] = useState<OpenDialog | null>(null);
  const request = useRef(0);
  const load = useCallback(async () => {
    if (!client) return;
    const token = ++request.current;
    setError('');
    try {
      const { payload } = await client.command({
        type: 'list_subscriptions',
        payload: { assistant_id, contact_id },
      });
      if (token === request.current) setItems(payload.subscriptions);
    } catch (cause) {
      if (token === request.current) setError(failureMessage(cause));
    }
  }, [client, assistant_id, contact_id]);
  useEffect(() => {
    void load();
  }, [load, revision]);

  async function save(subscription: SubscriptionSnapshot | null, configuration: SubscriptionDraft) {
    if (!client) return;
    if (subscription) {
      await client.command({
        type: 'update_subscription',
        payload: { subscription_id: subscription.subscription_id, ...configuration },
      });
      setDialog(null);
    } else {
      const { payload } = await client.command({
        type: 'create_subscription',
        payload: { assistant_id, contact_id, ...configuration },
      });
      setDialog({ kind: 'credentials', credentials: payload });
    }
    await load();
  }

  /** 菜单与确认弹窗里的操作：失败原因显示在列表下方。 */
  async function run(action: () => Promise<OpenDialog | null>) {
    if (busy) return;
    setBusy(true);
    setActionError('');
    try {
      setDialog(await action());
    } catch (cause) {
      setDialog(null);
      setActionError(failureMessage(cause));
    } finally {
      setBusy(false);
      await load();
    }
  }

  function setEnabled({ subscription_id, status }: SubscriptionSnapshot) {
    return run(async () => {
      await client?.command({
        type: 'set_subscription_enabled',
        payload: { subscription_id, enabled: status === 'paused' },
      });
      return null;
    });
  }

  function confirmed(kind: 'reset' | 'delete', { subscription_id }: SubscriptionSnapshot) {
    return run(async () => {
      if (!client) return null;
      if (kind === 'delete') {
        await client.command({ type: 'delete_subscription', payload: { subscription_id } });
        return null;
      }
      const { payload } = await client.command({ type: 'reset_subscription_token', payload: { subscription_id } });
      return { kind: 'credentials', credentials: payload };
    });
  }

  return (
    <>
      <header className={panelStyles.section_header}>
        <h3>订阅{items?.length ? ` (${items.length})` : ''}</h3>
        <button
          type="button"
          className={panelStyles.link}
          disabled={!client}
          onClick={() => setDialog({ kind: 'form', subscription: null })}
        >
          <Icon name="plus" size={12} />
          新建订阅
        </button>
      </header>
      {error ? (
        <p role="alert" className={panelStyles.error}>
          加载失败 ·{' '}
          <button type="button" className={panelStyles.link} onClick={() => void load()}>
            重试
          </button>
        </p>
      ) : items === null ? (
        <div className={panelStyles.skeleton} role="status" aria-label="正在读取订阅" />
      ) : !items.length ? (
        <p className={panelStyles.muted}>{empty}</p>
      ) : (
        <ul className={panelStyles.plans}>
          {items.map((subscription) => {
            const paused = subscription.status === 'paused';
            const openMenu = (location: ContextMenuLocation) => setMenu({ subscription, location });
            return (
              <li
                key={subscription.subscription_id}
                className={panelStyles.plan}
                data-paused={paused || undefined}
                onContextMenu={(event) => {
                  event.preventDefault();
                  openMenu({ x: event.clientX, y: event.clientY });
                }}
              >
                <span className={panelStyles.plan_icon} aria-hidden="true">
                  <Icon name={paused ? 'pause' : 'bell'} size={14} />
                </span>
                <div className={panelStyles.plan_body}>
                  <div className={panelStyles.plan_title}>
                    <span title={subscription.name}>{subscription.name}</span>
                    {paused && <small className={panelStyles.plan_badge}>已暂停</small>}
                  </div>
                  <p className={panelStyles.plan_rule}>
                    最短间隔 {subscription.interval_minutes} 分钟
                    {subscription.pending_count > 0 && ` · ${subscription.pending_count} 个待送达`}
                  </p>
                  <p className={panelStyles.plan_last} data-tone="muted">
                    {subscription.last_event_at_ms === undefined
                      ? '还没有收到事件'
                      : `最近收到 ${eventTime(subscription.last_event_at_ms)}`}
                  </p>
                  {subscription.status === 'reception_unavailable' && (
                    <p className={panelStyles.warning}>接待不可用，暂不接收事件。</p>
                  )}
                </div>
                <InlineIconButton
                  className={panelStyles.plan_more}
                  icon="more"
                  label={`更多操作 ${subscription.name}`}
                  disabled={!client || busy}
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
        <p role="alert" className={panelStyles.error}>
          {action_error}
        </p>
      )}
      {menu && (
        <ContextMenu
          aria_label="订阅操作"
          location={menu.location}
          on_close={() => setMenu(null)}
          items={[
            {
              label: '编辑',
              disabled: !client,
              on_select: () => setDialog({ kind: 'form', subscription: menu.subscription }),
            },
            {
              label: menu.subscription.status === 'paused' ? '恢复' : '暂停',
              disabled: !client,
              on_select: () => void setEnabled(menu.subscription),
            },
            {
              label: '重置令牌',
              disabled: !client,
              on_select: () => setDialog({ kind: 'reset', subscription: menu.subscription }),
            },
            {
              label: '删除',
              disabled: !client,
              on_select: () => setDialog({ kind: 'delete', subscription: menu.subscription }),
            },
          ]}
        />
      )}
      {dialog?.kind === 'form' && (
        <SubscriptionDialog
          initial={dialog.subscription}
          on_close={() => setDialog(null)}
          save={(configuration) => save(dialog.subscription, configuration)}
        />
      )}
      {dialog?.kind === 'credentials' && (
        <CredentialsDialog credentials={dialog.credentials} on_close={() => setDialog(null)} />
      )}
      {(dialog?.kind === 'reset' || dialog?.kind === 'delete') && (
        <Dialog
          aria_label={dialog.kind === 'reset' ? '重置令牌' : '删除订阅'}
          backdrop_class_name={dialogStyles.backdrop}
          dialog_class_name={dialogStyles.dialog}
          on_close={() => !busy && setDialog(null)}
          dismissible={!busy}
        >
          <h2>
            {dialog.kind === 'reset'
              ? `重置「${dialog.subscription.name}」的令牌？`
              : `删除订阅「${dialog.subscription.name}」？`}
          </h2>
          <p>
            {dialog.kind === 'reset'
              ? '旧令牌立即失效，需要把新令牌更新到推送脚本中。'
              : '此后脚本的推送会被拒绝，但脚本不会自动停止。'}
          </p>
          <footer>
            <Button disabled={busy} onClick={() => setDialog(null)}>
              取消
            </Button>
            <Button
              variant="danger"
              disabled={busy || !client}
              onClick={() => void confirmed(dialog.kind, dialog.subscription)}
            >
              {busy ? '处理中…' : dialog.kind === 'reset' ? '重置' : '删除'}
            </Button>
          </footer>
        </Dialog>
      )}
    </>
  );
});
