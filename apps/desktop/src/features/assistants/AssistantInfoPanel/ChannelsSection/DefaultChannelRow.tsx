import { useState } from 'react';
import type {
  AssistantChannelSnapshot,
  AssistantDefaultChannel,
  AssistantListItem,
  DeviceSummarySnapshot,
} from '@ez-assistant/protocol';
import { ContextMenu, type ContextMenuLocation } from '../../../../components/ContextMenu';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { failureMessage } from '../../AssistantStore';
import panelStyles from '../index.module.scss';
import { platformName } from './display';
import styles from './index.module.scss';

type DefaultChannelRowProps = {
  readonly item: AssistantListItem;
  readonly channels: readonly AssistantChannelSnapshot[];
  readonly terminals: readonly DeviceSummarySnapshot[];
};

type Option = { readonly label: string; readonly value: AssistantDefaultChannel };

function sameChannel(left: AssistantDefaultChannel, right: AssistantDefaultChannel) {
  if (left.kind === 'platform' && right.kind === 'platform') return left.platform === right.platform;
  if (left.kind === 'device' && right.kind === 'device') return left.device_id === right.device_id;
  return left.kind === right.kind;
}

/**
 * 默认渠道：助理主动发给主人、又没有指定渠道的消息（定时任务、汇报）发到这里。
 * 回复主人的消息仍回到主人发来的渠道。目标失效时 Runtime 回落内置私聊，这里只提示原因。
 */
export function DefaultChannelRow({ item, channels, terminals }: DefaultChannelRowProps) {
  const { assistants: store } = useRootStore();
  const [menu, setMenu] = useState<ContextMenuLocation | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const current = item.default_channel ?? { kind: 'builtin' };
  const options: Option[] = [
    { label: '内置私聊', value: { kind: 'builtin' } },
    ...channels
      .filter((channel) => channel.status !== 'stopped')
      .map((channel) => ({
        label: platformName[channel.platform],
        value: { kind: 'platform', platform: channel.platform } as const,
      })),
    ...terminals.map((device) => ({
      label: device.display_name,
      value: { kind: 'device', device_id: device.device_id } as const,
    })),
  ];
  const selected = options.find((option) => sameChannel(option.value, current));
  let label = selected?.label ?? '内置私聊';
  let hint = '';
  if (!selected && current.kind === 'platform') {
    label = platformName[current.platform];
    hint = '已断开，消息会留在内置私聊';
  } else if (!selected && current.kind === 'device') {
    label = '语音终端';
    hint = '终端已移出，消息会留在内置私聊';
  }

  async function choose(value: AssistantDefaultChannel) {
    if (!store.client || busy || sameChannel(value, current)) return;
    setBusy(true);
    setError('');
    try {
      await store.client.command({
        type: 'update_assistant',
        payload: { assistant_id: item.assistant_id, default_channel: value },
      });
      await store.list();
    } catch (cause) {
      setError(failureMessage(cause));
    } finally {
      setBusy(false);
    }
  }

  return (
    <div className={styles.default_channel}>
      <span>默认渠道</span>
      <button
        type="button"
        className={panelStyles.link}
        disabled={!store.client || busy}
        aria-haspopup="menu"
        onClick={(event) => {
          const bounds = event.currentTarget.getBoundingClientRect();
          setMenu({ x: bounds.left, y: bounds.bottom + 4 });
        }}
      >
        {label}
      </button>
      <p className={styles.detail}>{hint || '定时任务和汇报等主动消息发到这里；回复仍回到你发消息的渠道。'}</p>
      {error && (
        <p role="alert" className={panelStyles.error}>
          {error}
        </p>
      )}
      {menu && (
        <ContextMenu
          aria_label="选择默认渠道"
          location={menu}
          on_close={() => setMenu(null)}
          items={options.map((option) => ({
            label: (sameChannel(option.value, current) ? '✓ ' : '') + option.label,
            on_select: () => void choose(option.value),
          }))}
        />
      )}
    </div>
  );
}
