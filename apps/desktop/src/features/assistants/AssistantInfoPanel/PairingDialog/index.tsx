import { useEffect, useState } from 'react';
import { Button } from '../../../../components/Button';
import { Dialog } from '../../../../components/Dialog';
import dialogStyles from '../../assistant.module.scss';
import styles from './index.module.scss';

type PairingDialogProps = {
  /** 平台中文名。 */
  readonly platform: string;
  readonly code: string;
  readonly expires_at_ms: number;
  readonly busy: boolean;
  readonly on_close: () => void;
  readonly on_regenerate: () => void;
};

function remaining(expires_at_ms: number, now: number) {
  const seconds = Math.max(0, Math.ceil((expires_at_ms - now) / 1000));
  return Math.floor(seconds / 60) + ':' + String(seconds % 60).padStart(2, '0');
}

/**
 * 展示配对码与剩余时间。配对码只存在于这次命令结果与 Host 内存；绑定成功由上层根据
 * 连接快照中的主人变化关闭本弹窗，这里不推断结果。
 */
export function PairingDialog(props: PairingDialogProps) {
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const timer = window.setInterval(() => setNow(Date.now()), 1000);
    return () => window.clearInterval(timer);
  }, []);
  const expired = now >= props.expires_at_ms;
  return (
    <Dialog
      aria_label="配对主人"
      backdrop_class_name={dialogStyles.backdrop}
      dialog_class_name={dialogStyles.dialog}
      on_close={props.on_close}
    >
      <h2>配对主人</h2>
      <p>用你本人的{props.platform}私聊这个机器人，发送下面的配对码。</p>
      <output className={styles.code} data-expired={expired || undefined} aria-label="配对码">
        {props.code}
      </output>
      <p className={styles.hint}>
        {expired ? '配对码已过期' : '剩余 ' + remaining(props.expires_at_ms, now)}
      </p>
      <footer>
        <Button disabled={props.busy} onClick={props.on_regenerate}>
          {expired ? '重新获取' : '换一个'}
        </Button>
        <Button variant="primary" onClick={props.on_close}>
          关闭
        </Button>
      </footer>
    </Dialog>
  );
}
