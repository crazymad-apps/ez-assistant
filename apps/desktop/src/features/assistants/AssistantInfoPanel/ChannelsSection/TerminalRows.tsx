import { useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { DeviceSummarySnapshot } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { ContextMenu, type ContextMenuLocation } from '../../../../components/ContextMenu';
import { Dialog } from '../../../../components/Dialog';
import { Icon } from '../../../../components/Icon';
import { InlineIconButton } from '../../../../components/InlineIconButton';
import { TextInput } from '../../../../components/TextInput';
import { useRootStore } from '../../../../stores/RootStoreContext';
import dialogStyles from '../../assistant.module.scss';
import styles from './index.module.scss';

type TerminalRowsProps = {
  readonly terminals: readonly DeviceSummarySnapshot[];
};

/**
 * 助理的语音终端行：名称与在线状态，更多菜单里改名、移出。
 * 归属与名称以 Host 设备快照为准；操作只发意图，结果随快照刷新。
 */
export const TerminalRows = observer(function TerminalRows(props: TerminalRowsProps) {
  const { device_gateway: gateway } = useRootStore();
  const [menu, setMenu] = useState<{ device: DeviceSummarySnapshot; location: ContextMenuLocation } | null>(null);
  const [renaming, setRenaming] = useState<DeviceSummarySnapshot | null>(null);
  const [name, setName] = useState('');
  const [removing, setRemoving] = useState<DeviceSummarySnapshot | null>(null);
  const busy = gateway.pending_action !== null;

  async function rename() {
    if (renaming && (await gateway.renameDevice(renaming.device_id, name))) setRenaming(null);
  }

  async function remove() {
    if (removing && (await gateway.assignDevice(removing.device_id, null))) setRemoving(null);
  }

  return (
    <>
      <ul className={styles.channels} aria-label="语音终端">
        {props.terminals.map((device) => (
          <li
            key={device.device_id}
            className={styles.channel}
            onContextMenu={(event) => {
              event.preventDefault();
              setMenu({ device, location: { x: event.clientX, y: event.clientY } });
            }}
          >
            <span className={styles.channel_icon} aria-hidden="true">
              <Icon name="device" size={14} />
            </span>
            <div className={styles.channel_body}>
              <div className={styles.channel_title}>
                <span>{device.display_name}</span>
                <small className={styles.status} data-tone={device.connection ? 'success' : undefined}>
                  <i aria-hidden="true" />
                  {device.connection ? '在线' : '离线'}
                </small>
              </div>
              <p className={styles.detail}>语音终端</p>
            </div>
            <InlineIconButton
              className={styles.more}
              icon="more"
              label={'更多操作 ' + device.display_name}
              disabled={busy}
              onClick={(event) => {
                const bounds = event.currentTarget.getBoundingClientRect();
                setMenu({ device, location: { x: bounds.right - 120, y: bounds.bottom + 4 } });
              }}
            />
          </li>
        ))}
      </ul>
      {menu && (
        <ContextMenu
          aria_label="终端操作"
          location={menu.location}
          on_close={() => setMenu(null)}
          items={[
            {
              label: '改名',
              on_select: () => {
                setName(menu.device.display_name);
                setRenaming(menu.device);
              },
            },
            { label: '移出', on_select: () => setRemoving(menu.device) },
          ]}
        />
      )}
      {renaming && (
        <Dialog
          aria_label="终端改名"
          backdrop_class_name={dialogStyles.backdrop}
          dialog_class_name={dialogStyles.dialog}
          on_close={() => !busy && setRenaming(null)}
          dismissible={!busy}
        >
          <h2>终端改名</h2>
          <TextInput
            aria-label="终端名称"
            autoFocus
            maxLength={80}
            value={name}
            onChange={(event) => setName(event.target.value)}
            onKeyDown={(event) => {
              if (event.key === 'Enter') void rename();
            }}
          />
          {gateway.error_message && <p role="alert">{gateway.error_message}</p>}
          <footer>
            <Button disabled={busy} onClick={() => setRenaming(null)}>
              取消
            </Button>
            <Button variant="primary" disabled={busy || !name.trim()} onClick={() => void rename()}>
              保存
            </Button>
          </footer>
        </Dialog>
      )}
      {removing && (
        <Dialog
          aria_label="移出终端"
          backdrop_class_name={dialogStyles.backdrop}
          dialog_class_name={dialogStyles.dialog}
          on_close={() => !busy && setRemoving(null)}
          dismissible={!busy}
        >
          <h2>移出{removing.display_name}？</h2>
          <p>移出后终端仍保持配对，可以再加入这个或其他助理。</p>
          {gateway.error_message && <p role="alert">{gateway.error_message}</p>}
          <footer>
            <Button disabled={busy} onClick={() => setRemoving(null)}>
              取消
            </Button>
            <Button variant="danger" disabled={busy} onClick={() => void remove()}>
              {busy ? '正在处理…' : '移出'}
            </Button>
          </footer>
        </Dialog>
      )}
    </>
  );
});
