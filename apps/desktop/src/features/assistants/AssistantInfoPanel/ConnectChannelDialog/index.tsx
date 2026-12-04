import { useId, useRef, useState, type FormEvent, type MouseEvent } from 'react';
import { observer } from 'mobx-react-lite';
import { isTauri } from '@tauri-apps/api/core';
import type { AssistantChannelPlatform, AssistantChannelSnapshot } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Dialog } from '../../../../components/Dialog';
import { TextInput } from '../../../../components/TextInput';
import { openExternalHttpUrl } from '../../../../native-bridge/openExternalUrl';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { failureMessage } from '../../AssistantStore';
import dialogStyles from '../../assistant.module.scss';
import { platformName, platformSetup } from '../ChannelsSection/display';
import styles from './index.module.scss';

type ConnectChannelDialogProps = {
  readonly assistant_id: string;
  readonly platform: AssistantChannelPlatform;
  /** 更新已断开连接的凭据时，原应用的 ID。 */
  readonly current_client_id?: string;
  readonly on_close: () => void;
  readonly on_connected: (channels: AssistantChannelSnapshot[]) => void;
};

/** 填写平台应用凭据；Host 真实连通后才保存，失败时就地显示原因，Secret 不在前端留存。 */
export const ConnectChannelDialog = observer(function ConnectChannelDialog(props: ConnectChannelDialogProps) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const field_id = useId();
  const first = useRef<HTMLInputElement>(null);
  const [client_id, setClientId] = useState(props.current_client_id ?? '');
  const platform = platformName[props.platform];
  const setup = platformSetup[props.platform];
  const title = props.current_client_id ? '更新' + platform + '凭据' : '连接' + platform;
  const [client_secret, setClientSecret] = useState('');
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  const ready = client_id.trim() !== '' && client_secret.trim() !== '';
  async function submit(event: FormEvent) {
    event.preventDefault();
    if (!client || !ready || busy) return;
    setBusy(true);
    setError('');
    try {
      const result = await client.assistantChannelCommand({
        type: 'connect',
        payload: {
          assistant_id: props.assistant_id,
          credentials: { platform: props.platform, client_id: client_id.trim(), client_secret: client_secret.trim() },
        },
      });
      if (result.type === 'connect') props.on_connected(result.payload.channels);
    } catch (cause) {
      setError(failureMessage(cause));
    } finally {
      setBusy(false);
    }
  }
  function openConsole(event: MouseEvent<HTMLAnchorElement>) {
    if (!isTauri() || (event.button !== 0 && event.button !== 1)) return;
    event.preventDefault();
    void openExternalHttpUrl(event.currentTarget.href).catch(() => setError('无法使用系统浏览器打开' + platform + '开发者后台。'));
  }
  return (
    <Dialog
      aria_label={title}
      backdrop_class_name={dialogStyles.backdrop}
      dialog_class_name={dialogStyles.dialog}
      on_close={() => !busy && props.on_close()}
      dismissible={!busy}
      initial_focus_ref={first}
    >
      <h2>{title}</h2>
      <form className={styles.form} onSubmit={(event) => void submit(event)}>
        <p className={styles.guide}>
          在
          <a href={setup.console_url} target="_blank" rel="noreferrer" onClick={openConsole} onAuxClick={openConsole}>
            {platform}开发者后台
          </a>
          {setup.guide}
        </p>
        <fieldset disabled={busy} className={styles.fields}>
          <label className={styles.field}>
            <span id={field_id + '-id'}>{setup.id_label}</span>
            <TextInput
              ref={first}
              aria-labelledby={field_id + '-id'}
              value={client_id}
              onChange={(event) => setClientId(event.target.value)}
              placeholder={'应用的 ' + setup.id_label}
              autoComplete="off"
              spellCheck={false}
            />
          </label>
          <label className={styles.field}>
            <span id={field_id + '-secret'}>{setup.secret_label}</span>
            <TextInput
              type="password"
              aria-labelledby={field_id + '-secret'}
              value={client_secret}
              onChange={(event) => setClientSecret(event.target.value)}
              placeholder={'应用的 ' + setup.secret_label}
              autoComplete="off"
            />
          </label>
        </fieldset>
        {props.current_client_id !== undefined && client_id.trim() !== props.current_client_id && (
          <p className={styles.guide}>{props.platform === 'feishu' ? '换到其他飞书组织的应用后，需要重新配对主人。' : '换用其他应用后，需要重新配对主人。'}</p>
        )}
        {error && (
          <p role="alert" className={styles.form_error}>
            {error}
          </p>
        )}
        <footer>
          <Button type="button" disabled={busy} onClick={props.on_close}>
            取消
          </Button>
          <Button type="submit" variant="primary" disabled={!client || !ready || busy}>
            {busy ? '正在连接…' : '连接'}
          </Button>
        </footer>
      </form>
    </Dialog>
  );
});
