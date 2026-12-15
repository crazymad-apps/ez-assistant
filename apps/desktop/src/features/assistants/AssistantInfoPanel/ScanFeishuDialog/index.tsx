import { useEffect, useState, type MouseEvent } from 'react';
import { observer } from 'mobx-react-lite';
import { QRCodeSVG } from 'qrcode.react';
import { isTauri } from '@tauri-apps/api/core';
import type { AssistantChannelSnapshot } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Dialog } from '../../../../components/Dialog';
import { openExternalHttpUrl } from '../../../../native-bridge/openExternalUrl';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { failureMessage } from '../../AssistantStore';
import dialogStyles from '../../assistant.module.scss';
import styles from './index.module.scss';

type ScanFeishuDialogProps = {
  readonly assistant_id: string;
  readonly on_close: () => void;
  readonly on_manual: () => void;
  readonly on_connected: (channels: AssistantChannelSnapshot[]) => void;
};

/**
 * 扫码创建飞书应用。授权码和凭据只在 Host；这里只展示链接并按 Host 给出的间隔查询结果，
 * 关闭弹窗即停止查询。
 */
export const ScanFeishuDialog = observer(function ScanFeishuDialog(props: ScanFeishuDialogProps) {
  const { assistant_id, on_connected } = props;
  const { assistants: store } = useRootStore();
  const client = store.client;
  const [url, setUrl] = useState('');
  const [error, setError] = useState('');
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    if (!client) return;
    let active = true;
    let timer = 0;
    setUrl('');
    setError('');
    const fail = (cause: unknown) => {
      if (!active) return;
      setUrl('');
      setError(failureMessage(cause));
    };
    const poll = async () => {
      try {
        const result = await client.assistantChannelCommand({ type: 'poll_registration', payload: { assistant_id } });
        if (!active || result.type !== 'poll_registration') return;
        if (result.payload.state === 'connected') on_connected(result.payload.payload.channels);
        else timer = window.setTimeout(() => void poll(), result.payload.payload.interval_ms);
      } catch (cause) {
        fail(cause);
      }
    };
    void (async () => {
      try {
        const result = await client.assistantChannelCommand({ type: 'start_registration', payload: { assistant_id } });
        if (!active || result.type !== 'start_registration') return;
        setUrl(result.payload.url);
        timer = window.setTimeout(() => void poll(), result.payload.interval_ms);
      } catch (cause) {
        fail(cause);
      }
    })();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
    // on_connected 由父组件内联创建，变化时不应重新申请二维码。
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [client, assistant_id, attempt]);
  function openLink(event: MouseEvent<HTMLAnchorElement>) {
    if (!isTauri() || (event.button !== 0 && event.button !== 1)) return;
    event.preventDefault();
    void openExternalHttpUrl(url).catch(() => setError('无法打开系统浏览器，请改用扫码。'));
  }
  return (
    <Dialog
      aria_label="连接飞书"
      backdrop_class_name={dialogStyles.backdrop}
      dialog_class_name={dialogStyles.dialog}
      on_close={props.on_close}
    >
      <h2>连接飞书</h2>
      <p>用飞书扫码创建机器人。扫码的人将成为这个助理在飞书上的主人。</p>
      <div className={styles.code}>
        {url ? <QRCodeSVG value={url} size={256} title="飞书授权二维码" /> : !error && '正在获取二维码…'}
      </div>
      {url && (
        <p className={styles.hint}>
          也可以
          <a href={url} target="_blank" rel="noreferrer" onClick={openLink} onAuxClick={openLink}>
            在浏览器中打开
          </a>
        </p>
      )}
      {error && (
        <p role="alert" className={styles.error}>
          {error}
        </p>
      )}
      <footer>
        {error && !url && <Button onClick={() => setAttempt((value) => value + 1)}>重新获取</Button>}
        <Button onClick={props.on_manual}>手动填写</Button>
        <Button onClick={props.on_close}>取消</Button>
      </footer>
    </Dialog>
  );
});
