import { useCallback, useEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantChannelSnapshot, AssistantListItem } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { ContextMenu, type ContextMenuLocation } from '../../../../components/ContextMenu';
import { Dialog } from '../../../../components/Dialog';
import { Icon } from '../../../../components/Icon';
import { InlineIconButton } from '../../../../components/InlineIconButton';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { failureMessage } from '../../AssistantStore';
import dialogStyles from '../../assistant.module.scss';
import panelStyles from '../index.module.scss';
import { AddTerminalDialog } from '../AddTerminalDialog';
import { ConnectChannelDialog } from '../ConnectChannelDialog';
import { GroupPermissionDialog } from '../GroupPermissionDialog';
import { PairingDialog } from '../PairingDialog';
import { ReceptionDialog, receptionModes } from '../ReceptionDialog';
import { ScanFeishuDialog } from '../ScanFeishuDialog';
import { type ConnectablePlatform, channelStatus, connectablePlatforms, connectionHistory, platformName } from './display';
import { DefaultChannelRow } from './DefaultChannelRow';
import { TerminalRows } from './TerminalRows';
import styles from './index.module.scss';

type Confirmation = { kind: 'disconnect' | 'clear_owner'; channel: AssistantChannelSnapshot };
type Connecting = { platform: ConnectablePlatform; current_client_id?: string; scan?: boolean };
type PairingView = { channel_id: string; code: string; expires_at_ms: number; previous_bound_at: number | null };


const confirmation = {
  disconnect: {
    title: (platform: string) => '断开' + platform,
    body: (platform: string) => '助理将停止收发' + platform + '消息；主人配对、联系人和聊天记录都保留，之后可以重新连接。',
    action: '断开',
  },
  clear_owner: {
    title: () => '解除主人',
    body: (platform: string) => '原账号将不能再以主人身份在' + platform + '里和助理私聊。之后可以重新配对。',
    action: '解除',
  },
} as const;

/**
 * 助理的外部渠道：连接、查看状态、配对或解除主人、断开机器人；以及归属这个助理的语音终端。
 * 连接列表是 Host 投影，不在前端保存副本；收到 `assistant_channels_changed` 或操作完成后重读。
 * 终端来自 Host 设备快照中归属本助理的已配对终端。
 */
export const ChannelsSection = observer(function ChannelsSection({ item }: { item: AssistantListItem }) {
  const { assistants: store, device_gateway: gateway } = useRootStore();
  const client = store.client;
  const id = item.assistant_id;
  const revision = store.channel_revisions[id] ?? 0;
  const [channels, setChannels] = useState<AssistantChannelSnapshot[]>([]);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [connecting, setConnecting] = useState<Connecting | null>(null);
  const [confirm, setConfirm] = useState<Confirmation | null>(null);
  const [pairing, setPairing] = useState<PairingView | null>(null);
  const [reception, setReception] = useState<AssistantChannelSnapshot | null>(null);
  const [menu, setMenu] = useState<{ channel: AssistantChannelSnapshot; location: ContextMenuLocation } | null>(null);
  const [group_guide, setGroupGuide] = useState(false);
  const [adding_terminal, setAddingTerminal] = useState(false);
  const [busy, setBusy] = useState(false);
  const [action_error, setActionError] = useState('');
  const request = useRef(0);
  const load = useCallback(async () => {
    if (!client) return;
    const token = ++request.current;
    setError('');
    try {
      const result = await client.assistantChannelCommand({ type: 'list', payload: { assistant_id: id } });
      if (token === request.current && result.type === 'list') setChannels(result.payload.channels);
    } catch (cause) {
      if (token === request.current) setError(failureMessage(cause));
    } finally {
      if (token === request.current) setLoading(false);
    }
  }, [client, id]);
  useEffect(() => {
    void load();
  }, [load, revision]);
  useEffect(() => {
    if (!gateway.snapshot) void gateway.load(true);
  }, [gateway]);
  const terminals = (gateway.snapshot?.devices ?? []).filter(
    (device) => device.lifecycle === 'paired' && device.assistant_id === id,
  );
  const pairing_channel = channels.find((channel) => channel.channel_id === pairing?.channel_id);
  // 配对成功以 Host 快照中主人绑定时间变化为准；弹窗只在看到新绑定后关闭。
  const bound_at = pairing_channel?.owner?.bound_at_ms ?? null;
  useEffect(() => {
    if (pairing && bound_at !== null && bound_at !== pairing.previous_bound_at) {
      setPairing(null);
    }
  }, [pairing, bound_at]);
  async function startPairing(channel: AssistantChannelSnapshot) {
    if (!client || busy) return;
    setBusy(true);
    setActionError('');
    try {
      const result = await client.assistantChannelCommand({
        type: 'start_pairing',
        payload: { channel_id: channel.channel_id },
      });
      if (result.type === 'start_pairing')
        setPairing({ ...result.payload, channel_id: channel.channel_id, previous_bound_at: channel.owner?.bound_at_ms ?? null });
    } catch (cause) {
      setActionError(failureMessage(cause));
    } finally {
      setBusy(false);
    }
  }
  async function confirmAction(action: Confirmation) {
    if (!client || busy) return;
    setBusy(true);
    setActionError('');
    try {
      const channel_id = action.channel.channel_id;
      await client.assistantChannelCommand(
        action.kind === 'disconnect'
          ? { type: 'disconnect', payload: { channel_id } }
          : { type: 'clear_owner', payload: { channel_id } },
      );
      setConfirm(null);
    } catch (cause) {
      setConfirm(null);
      setActionError(failureMessage(cause));
    } finally {
      setBusy(false);
      await load();
    }
  }
  async function reconnect(channel: AssistantChannelSnapshot) {
    if (!client || busy) return;
    setBusy(true);
    setActionError('');
    try {
      await client.assistantChannelCommand({ type: 'reconnect', payload: { channel_id: channel.channel_id } });
    } catch (cause) {
      setActionError(failureMessage(cause));
    } finally {
      setBusy(false);
      await load();
    }
  }
  const openMenu = (channel: AssistantChannelSnapshot, location: ContextMenuLocation) => setMenu({ channel, location });
  let body;
  if (error) {
    body = (
      <p role="alert" className={panelStyles.error}>
        加载失败 ·{' '}
        <button type="button" className={panelStyles.link} onClick={() => void load()}>
          重试
        </button>
      </p>
    );
  } else if (loading) {
    body = <div className={panelStyles.skeleton} role="status" aria-label="正在读取外部渠道" />;
  } else if (!channels.length) {
    body = terminals.length ? null : (
      <p className={panelStyles.muted}>连接钉钉、飞书机器人或添加语音终端后，可以在那里和助理私聊。</p>
    );
  } else {
    // 每个渠道一行：名称与状态、主人与应用标识、断开记录；操作收进更多菜单，便于以后并列多个平台。
    body = (
      <ul className={styles.channels}>
        {channels.map((channel) => {
          const status = channelStatus[channel.status];
          const history = connectionHistory(channel);
          return (
            <li
              key={channel.channel_id}
              className={styles.channel}
              onContextMenu={(event) => {
                event.preventDefault();
                openMenu(channel, { x: event.clientX, y: event.clientY });
              }}
            >
              <span className={styles.channel_icon} aria-hidden="true">
                <Icon name="channel" size={14} />
              </span>
              <div className={styles.channel_body}>
                <div className={styles.channel_title}>
                  <span>{platformName[channel.platform]}</span>
                  <small className={styles.status} data-tone={status.tone}>
                    <i aria-hidden="true" />
                    {status.label}
                  </small>
                </div>
                <p className={styles.detail} title={channel.client_id}>
                  {channel.owner ? '主人：' + channel.owner.display_name : '尚未配对主人'}
                  {' · '}
                  {channel.client_id}
                </p>
                {history && <p className={styles.detail}>{history}</p>}
                <p className={styles.detail}>
                  {channel.reception.enabled
                    ? '接待联系人 · ' + receptionModes.find((m) => m.mode === channel.reception.mode)?.label
                    : '只与主人私聊'}
                </p>
              </div>
              <InlineIconButton
                className={styles.more}
                icon="more"
                label={'更多操作 ' + platformName[channel.platform]}
                disabled={!client || busy}
                onClick={(event) => {
                  const bounds = event.currentTarget.getBoundingClientRect();
                  openMenu(channel, { x: bounds.right - 120, y: bounds.bottom + 4 });
                }}
              />
            </li>
          );
        })}
      </ul>
    );
  }
  const unconnected =
    loading || error ? [] : connectablePlatforms.filter((platform) => !channels.some((channel) => channel.platform === platform));
  return (
    <section className={panelStyles.section} aria-label="外部渠道">
      <header className={panelStyles.section_header}>
        <h3>外部渠道</h3>
        <span className={styles.connect}>
          {unconnected.map((platform) => (
            <button
              key={platform}
              type="button"
              className={panelStyles.link}
              disabled={!client}
              onClick={() => setConnecting({ platform, scan: platform === 'feishu' })}
            >
              <Icon name="plus" size={12} />
              {'连接' + platformName[platform]}
            </button>
          ))}
          <button type="button" className={panelStyles.link} disabled={!client} onClick={() => setAddingTerminal(true)}>
            <Icon name="plus" size={12} />
            添加终端
          </button>
        </span>
      </header>
      {body}
      {terminals.length > 0 && <TerminalRows terminals={terminals} />}
      {!loading && !error && (channels.length > 0 || terminals.length > 0 || item.default_channel?.kind !== 'builtin') && (
        <DefaultChannelRow item={item} channels={channels} terminals={terminals} />
      )}
      {action_error && (
        <p role="alert" className={panelStyles.error}>
          {action_error}
        </p>
      )}
      {menu && (
        <ContextMenu
          aria_label="渠道操作"
          location={menu.location}
          on_close={() => setMenu(null)}
          items={
            // 已断开的连接只能恢复：沿用已保存的凭据，或更新应用凭据。
            menu.channel.status === 'stopped'
              ? [
                  { label: '重新连接', disabled: !client, on_select: () => void reconnect(menu.channel) },
                  {
                    label: '更新凭据',
                    disabled: !client,
                    on_select: () => setConnecting({ platform: menu.channel.platform as ConnectablePlatform, current_client_id: menu.channel.client_id }),
                  },
                ]
              : [
                  {
                    label: menu.channel.owner ? '重新配对' : '配对主人',
                    disabled: !client,
                    on_select: () => void startPairing(menu.channel),
                  },
                  ...(menu.channel.owner
                    ? [{ label: '解除主人', disabled: !client, on_select: () => setConfirm({ kind: 'clear_owner' as const, channel: menu.channel }) }]
                    : []),
                  { label: '接待设置', disabled: !client, on_select: () => setReception(menu.channel) },
                  // 早先接入的飞书应用没有群权限，补开之前不会出现任何群。
                  ...(menu.channel.platform === 'feishu'
                    ? [{ label: '群聊权限', on_select: () => setGroupGuide(true) }]
                    : []),
                  { label: '断开', disabled: !client, on_select: () => setConfirm({ kind: 'disconnect' as const, channel: menu.channel }) },
                ]
          }
        />
      )}
      {pairing && pairing_channel && (
        <PairingDialog
          platform={platformName[pairing_channel.platform]}
          code={pairing.code}
          expires_at_ms={pairing.expires_at_ms}
          busy={busy}
          on_close={() => setPairing(null)}
          on_regenerate={() => void startPairing(pairing_channel)}
        />
      )}
      {reception && (
        <ReceptionDialog
          initial={reception.reception}
          platform={reception.platform}
          capabilities={item.capabilities}
          on_close={() => setReception(null)}
          save={async (next) => {
            const result = await client?.assistantChannelCommand({
              type: 'update_reception',
              payload: { channel_id: reception.channel_id, reception: next },
            });
            if (result?.type === 'update_reception') {
              setChannels(result.payload.channels);
              setReception(null);
            }
          }}
        />
      )}
      {group_guide && <GroupPermissionDialog on_close={() => setGroupGuide(false)} />}
      {adding_terminal && <AddTerminalDialog assistant_id={id} on_close={() => setAddingTerminal(false)} />}
      {connecting?.scan && (
        <ScanFeishuDialog
          assistant_id={id}
          on_close={() => setConnecting(null)}
          on_manual={() => setConnecting({ platform: connecting.platform })}
          on_connected={(next) => {
            setChannels(next);
            setConnecting(null);
          }}
        />
      )}
      {connecting && !connecting.scan && (
        <ConnectChannelDialog
          assistant_id={id}
          platform={connecting.platform}
          current_client_id={connecting.current_client_id}
          on_close={() => setConnecting(null)}
          on_connected={(next) => {
            setChannels(next);
            setConnecting(null);
          }}
        />
      )}
      {confirm && (
        <Dialog
          aria_label={confirmation[confirm.kind].title(platformName[confirm.channel.platform])}
          backdrop_class_name={dialogStyles.backdrop}
          dialog_class_name={dialogStyles.dialog}
          on_close={() => !busy && setConfirm(null)}
          dismissible={!busy}
        >
          <h2>{confirmation[confirm.kind].title(platformName[confirm.channel.platform])}？</h2>
          <p>{confirmation[confirm.kind].body(platformName[confirm.channel.platform])}</p>
          <footer>
            <Button disabled={busy} onClick={() => setConfirm(null)}>
              取消
            </Button>
            <Button variant="danger" disabled={busy || !client} onClick={() => void confirmAction(confirm)}>
              {busy ? '正在处理…' : confirmation[confirm.kind].action}
            </Button>
          </footer>
        </Dialog>
      )}
    </section>
  );
});
