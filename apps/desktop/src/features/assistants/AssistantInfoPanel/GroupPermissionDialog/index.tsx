import { Button } from '../../../../components/Button';
import { Dialog } from '../../../../components/Dialog';
import dialogStyles from '../../assistant.module.scss';
import styles from './index.module.scss';

/** 已接入的飞书应用补开群权限的步骤；不需要重新扫码。 */
export function GroupPermissionDialog({ on_close }: { on_close(): void }) {
  return (
    <Dialog
      aria_label="飞书群聊权限"
      backdrop_class_name={dialogStyles.backdrop}
      dialog_class_name={dialogStyles.dialog}
      on_close={on_close}
    >
      <h2>飞书群聊权限</h2>
      <p>看不到群时，需要在飞书后台为应用补开权限：</p>
      <ol className={styles.steps}>
        <li>打开飞书开发者后台，进入这个应用的「权限管理」。</li>
        <li>
          开通 <code>im:message.group_at_msg:readonly</code> 和 <code>im:chat:readonly</code>。
        </li>
        <li>在「版本管理与发布」中创建版本并发布。</li>
        <li>把机器人加入群，在群里 @ 它一次，群就会出现在「群聊」中。</li>
      </ol>
      <footer>
        <Button variant="primary" onClick={on_close}>
          知道了
        </Button>
      </footer>
    </Dialog>
  );
}
