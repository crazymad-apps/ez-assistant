import { useState } from 'react';
import type { SubscriptionCredentials } from '@ez-assistant/protocol';
import { Button } from '../../../../components/Button';
import { Dialog } from '../../../../components/Dialog';
import { InlineIconButton } from '../../../../components/InlineIconButton';
import { copyText } from '../../../../platform/clipboard';
import { failureMessage } from '../../AssistantStore';
import dialogStyles from '../../assistant.module.scss';
import styles from './index.module.scss';

export function pushExample({ subscription, token }: SubscriptionCredentials) {
  return [
    `curl -X POST '${subscription.endpoint}'`,
    `  -H 'Authorization: Bearer ${token}'`,
    `  -H 'Content-Type: application/json'`,
    `  -d '{"text":"测试事件"}'`,
  ].join(' \\\n');
}

/** 新建或重置后显示一次地址与令牌；只能用按钮关闭，避免误触后丢失令牌。 */
export function CredentialsDialog({
  credentials,
  on_close,
}: {
  credentials: SubscriptionCredentials;
  on_close(): void;
}) {
  const [copied, setCopied] = useState('');
  const [error, setError] = useState('');
  const rows = [
    { label: '地址', value: credentials.subscription.endpoint },
    { label: '令牌', value: credentials.token },
    { label: '示例命令', value: pushExample(credentials) },
  ];
  async function copy(label: string, value: string) {
    setError('');
    try {
      await copyText(value);
      setCopied(label);
    } catch (cause) {
      setError(failureMessage(cause));
    }
  }
  return (
    <Dialog
      aria_label="推送地址与令牌"
      backdrop_class_name={dialogStyles.backdrop}
      dialog_class_name={dialogStyles.dialog}
      on_close={on_close}
      dismissible={false}
    >
      <h2>推送地址与令牌 · {credentials.subscription.name}</h2>
      <p>令牌只显示这一次，关闭后无法再查看，忘记时只能重置。只有运行助理的那台电脑上的程序可以推送。</p>
      {rows.map(({ label, value }) => (
        <div key={label} className={styles.credential}>
          <header>
            <span>{label}</span>
            <InlineIconButton
              icon={copied === label ? 'check' : 'copy'}
              label={`复制${label}`}
              onClick={() => void copy(label, value)}
            />
          </header>
          <pre aria-label={label}>{value}</pre>
        </div>
      ))}
      {error && (
        <p role="alert" className={styles.error}>
          {error}
        </p>
      )}
      <footer>
        <Button variant="primary" onClick={on_close}>
          已保存，关闭
        </Button>
      </footer>
    </Dialog>
  );
}
