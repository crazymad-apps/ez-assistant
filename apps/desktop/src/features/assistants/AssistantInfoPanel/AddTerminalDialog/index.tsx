import { useEffect, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantId } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Dialog } from '../../../../components/Dialog';
import { Icon } from '../../../../components/Icon';
import { TextInput } from '../../../../components/TextInput';
import { useRootStore } from '../../../../stores/RootStoreContext';
import dialogStyles from '../../assistant.module.scss';
import styles from './index.module.scss';

type AddTerminalDialogProps = {
  readonly assistant_id: AssistantId;
  readonly on_close: () => void;
};

type Candidate = {
  readonly key: string;
  readonly name: string;
  readonly detail: string;
  readonly action: string;
  readonly pending_action: string;
  readonly run: () => Promise<boolean>;
};

/**
 * 为助理添加语音终端：已配对未归属的直接加入；附近发现或请求配对的终端，配对后即归这个助理。
 * 打开期间保持配对窗口，关闭时收起；需要配对码的终端在这里输入它显示或播报的 6 位码。
 * 候选都来自 Host 设备快照，加入成功以快照中的归属为准，这里不推断结果。
 */
export const AddTerminalDialog = observer(function AddTerminalDialog(props: AddTerminalDialogProps) {
  const { device_gateway: gateway } = useRootStore();
  const snapshot = gateway.snapshot;
  const [codes, setCodes] = useState<Record<string, string>>({});
  useEffect(() => {
    void gateway.load(true).then(() => {
      if (gateway.snapshot?.enabled) void gateway.openPairingWindow();
    });
    return () => {
      void gateway.closePairingWindow();
    };
  }, [gateway]);
  const assistant_id = props.assistant_id;
  const unassigned: Candidate[] = (snapshot?.devices ?? [])
    .filter((device) => device.lifecycle === 'paired' && !device.assistant_id)
    .map((device) => ({
      key: device.device_id,
      name: device.display_name,
      detail: device.connection ? '已配对 · 在线' : '已配对 · 离线',
      action: '加入',
      pending_action: 'assign:' + device.device_id,
      run: () => gateway.assignDevice(device.device_id, assistant_id),
    }));
  const discovered = snapshot?.discovered_devices ?? [];
  const fingerprints = new Set(discovered.map((device) => device.key_fingerprint.toUpperCase()));
  const nearby: Candidate[] = [
    ...discovered.map((device) => ({
      key: device.discovery_id,
      name: device.display_name,
      detail: '附近发现',
      action: '连接',
      pending_action: 'connect:' + device.discovery_id,
      run: () => gateway.connectDiscoveredDevice(device.discovery_id, null, assistant_id),
    })),
    ...(snapshot?.pending_pairings ?? [])
      .filter(
        (pending) =>
          pending.mode === 'direct_confirm' &&
          (!pending.key_fingerprint || !fingerprints.has(pending.key_fingerprint.toUpperCase())),
      )
      .map((pending) => ({
        key: pending.pairing_request_id,
        name: pending.display_name,
        detail: '请求配对',
        action: '确认',
        pending_action: 'pairing:' + pending.pairing_request_id,
        run: () => gateway.confirmPairing(pending.pairing_request_id, null, null, assistant_id),
      })),
  ];
  const code_pairings = (snapshot?.pending_pairings ?? []).filter((pending) => pending.mode === 'spake2');
  const busy = gateway.pending_action !== null;
  const enabled = snapshot?.enabled ?? false;
  const empty = unassigned.length === 0 && nearby.length === 0 && code_pairings.length === 0;
  const candidates = [...unassigned, ...nearby];
  return (
    <Dialog
      aria_label="添加语音终端"
      backdrop_class_name={dialogStyles.backdrop}
      dialog_class_name={dialogStyles.dialog}
      on_close={props.on_close}
    >
      <h2>添加语音终端</h2>
      {snapshot && !enabled ? (
        <p className={styles.hint}>
          设备接入未开启。
          <button
            type="button"
            className={styles.link}
            disabled={busy || gateway.stale}
            onClick={() =>
              void gateway.setAccessEnabled(true).then((enabled) => enabled && gateway.openPairingWindow())
            }
          >
            开启
          </button>
        </p>
      ) : (
        <p className={styles.hint}>终端开机并连上同一 Wi-Fi 后会出现在这里。</p>
      )}
      {candidates.length > 0 && (
        <ul className={styles.candidates}>
          {candidates.map((candidate) => (
            <li key={candidate.key} className={styles.candidate}>
              <span className={styles.icon} aria-hidden="true">
                <Icon name="device" size={14} />
              </span>
              <div className={styles.body}>
                <strong>{candidate.name}</strong>
                <small>{candidate.detail}</small>
              </div>
              <Button disabled={busy} onClick={() => void candidate.run()}>
                {gateway.pending_action === candidate.pending_action ? '处理中…' : candidate.action}
              </Button>
            </li>
          ))}
        </ul>
      )}
      {code_pairings.length > 0 && (
        <ul className={styles.candidates}>
          {code_pairings.map((pending) => {
            const code = codes[pending.pairing_request_id] ?? '';
            return (
              <li key={pending.pairing_request_id} className={styles.candidate}>
                <span className={styles.icon} aria-hidden="true">
                  <Icon name="device" size={14} />
                </span>
                <div className={styles.body}>
                  <strong>{pending.display_name}</strong>
                  <TextInput
                    aria-label={'配对码 ' + pending.display_name}
                    className={styles.code}
                    inputMode="numeric"
                    maxLength={6}
                    placeholder="终端上的 6 位配对码"
                    value={code}
                    onChange={(event) =>
                      setCodes({ ...codes, [pending.pairing_request_id]: event.target.value.replace(/\D/g, '') })
                    }
                  />
                </div>
                <Button
                  disabled={busy || code.length !== 6}
                  onClick={() => void gateway.confirmPairing(pending.pairing_request_id, code, null, assistant_id)}
                >
                  {gateway.pending_action === 'pairing:' + pending.pairing_request_id ? '处理中…' : '配对'}
                </Button>
              </li>
            );
          })}
        </ul>
      )}
      {empty && enabled && <p className={styles.empty}>暂未发现可添加的终端。</p>}
      {gateway.error_message && (
        <p role="alert" className={styles.error}>
          {gateway.error_message}
        </p>
      )}
      <footer>
        <Button variant="primary" onClick={props.on_close}>
          完成
        </Button>
      </footer>
    </Dialog>
  );
});
