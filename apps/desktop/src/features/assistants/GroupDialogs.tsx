import { useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantGroupSnapshot } from '@ez-assistant/protocol';
import { Button } from '../../components/Button';
import { Checkbox } from '../../components/Checkbox';
import { Dialog } from '../../components/Dialog';
import { TextInput } from '../../components/TextInput';
import { randomUuid } from '../../platform/randomUuid';
import { useRootStore } from '../../stores/RootStoreContext';
import { failureMessage } from './AssistantStore';
import styles from './assistant.module.scss';

/** 新建群聊至少要选的助理数，与 Runtime 的 `MIN_GROUP_ASSISTANTS` 一致。 */
const MIN_GROUP_ASSISTANTS = 2;

/** 新建群聊：群名可留空（Runtime 用成员名称拼成），至少勾选两个助理。 */
export const CreateGroupDialog = observer(function CreateGroupDialog() {
  const { assistants } = useRootStore();
  const client = assistants.client;
  const [name, setName] = useState('');
  const [members, setMembers] = useState<string[]>([]);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  // 重试沿用同一个请求键，避免网络抖动建出两个群。
  const key = useRef(randomUuid());
  const ready = members.length >= MIN_GROUP_ASSISTANTS && !!client && !busy;
  async function create() {
    if (!client || !ready) return;
    setBusy(true);
    setError('');
    try {
      const { payload } = await client.command({
        type: 'create_assistant_group',
        payload: { name: name.trim() || undefined, assistant_ids: members, idempotency_key: key.current },
      });
      if (assistants.client !== client) return;
      await assistants.groups.list();
      assistants.openDialog(null);
      assistants.selectGroup(payload.group_id);
    } catch (cause) {
      setError(failureMessage(cause));
    } finally {
      setBusy(false);
    }
  }
  const close = () => {
    if (!busy) assistants.openDialog(null);
  };
  return (
    <Dialog aria_label="新建群聊" backdrop_class_name={styles.backdrop} dialog_class_name={styles.dialog}
      on_close={close} dismissible={!busy}>
      <h2>新建群聊</h2>
      <TextInput aria-label="群名称" placeholder="群名称（可选）" maxLength={40} value={name}
        onChange={(event) => setName(event.target.value)} />
      <div className={styles.catalog} role="group" aria-label="选择助理">
        <div className={styles.choices} data-size="tall">
          {assistants.items.map((item) => {
            const checked = members.includes(item.assistant_id);
            return (
              <label key={item.assistant_id}>
                <Checkbox checked={checked} onChange={() => setMembers(checked
                  ? members.filter((id) => id !== item.assistant_id)
                  : [...members, item.assistant_id])} />
                <span>{item.name}</span>
              </label>
            );
          })}
          {!assistants.items.length && <small className={styles.empty_choice}>还没有助理</small>}
        </div>
      </div>
      {error && <p role="alert">{error}</p>}
      <footer>
        <Button disabled={busy} onClick={close}>取消</Button>
        <Button variant="primary" disabled={!ready} title={members.length < MIN_GROUP_ASSISTANTS ? '至少选择两个助理' : undefined}
          onClick={() => void create()}>
          {busy ? '正在创建…' : '创建'}
        </Button>
      </footer>
    </Dialog>
  );
});

/** 解散群：删除群消息和群文件；各助理已看到的内容留在它们自己的对话中。 */
export const DissolveGroupDialog = observer(function DissolveGroupDialog({ group }: { group: AssistantGroupSnapshot }) {
  const { assistants } = useRootStore();
  const client = assistants.client;
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  async function dissolve() {
    if (!client || busy) return;
    setBusy(true);
    setError('');
    try {
      await client.command({ type: 'delete_assistant_group', payload: { group_id: group.group_id } });
      if (assistants.client !== client) return;
      assistants.openDialog(null);
      if (assistants.selected_group === group.group_id) assistants.closeGroup();
      await assistants.groups.list();
    } catch (cause) {
      setError(failureMessage(cause));
    } finally {
      setBusy(false);
    }
  }
  const close = () => {
    if (!busy) assistants.openDialog(null);
  };
  return (
    <Dialog aria_label="解散群聊" backdrop_class_name={styles.backdrop} dialog_class_name={styles.dialog}
      on_close={close} dismissible={!busy}>
      <h2>解散「{group.name}」？</h2>
      <p>解散后群消息和文件都会删除。</p>
      {error && <p role="alert">{error}</p>}
      <footer>
        <Button disabled={busy} onClick={close}>取消</Button>
        <Button variant="danger" disabled={busy || !client} onClick={() => void dissolve()}>
          {busy ? '正在解散…' : '解散'}
        </Button>
      </footer>
    </Dialog>
  );
});
