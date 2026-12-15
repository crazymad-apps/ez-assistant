import { useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantGroupSnapshot, UpdateAssistantGroupRequest } from '@ez-assistant/protocol';
import { Icon } from '../../../components/Icon';
import { InlineIconButton } from '../../../components/InlineIconButton';
import { SelectionPopover } from '../../../components/SelectionPopover';
import { TextInput } from '../../../components/TextInput';
import { useRootStore } from '../../../stores/RootStoreContext';
import { Avatar } from '../AssistantList';
import { failureMessage } from '../AssistantStore';
import { GroupAvatar } from '../GroupList';
import { InfoPanelShell, type PanelMode } from '.';
import styles from './index.module.scss';

/**
 * 群右侧栏：群名（可改）、成员（添加、移出）与解散。改动都直接提交 Runtime，
 * 以命令结果和随后的群列表为准，不在前端维护成员副本。
 */
export const GroupInfoPanel = observer(function GroupInfoPanel({
  group,
  mode,
}: {
  group: AssistantGroupSnapshot;
  mode: PanelMode;
}) {
  const { assistants: store } = useRootStore();
  const online = !!store.client;
  const [name, setName] = useState(group.name);
  const [adding, setAdding] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState('');
  async function update(change: Omit<UpdateAssistantGroupRequest, 'group_id'>) {
    const client = store.client;
    if (!client || busy) return;
    setBusy(true);
    setError('');
    try {
      const { payload } = await client.command({
        type: 'update_assistant_group',
        payload: { group_id: group.group_id, ...change },
      });
      setName(payload.name);
      await store.groups.list();
    } catch (cause) {
      setError(failureMessage(cause));
      setName(group.name);
    } finally {
      setBusy(false);
    }
  }
  function rename() {
    const next = name.trim();
    if (!next) setName(group.name);
    else if (next !== group.name) void update({ name: next });
  }
  const candidates = store.items
    .filter((item) => !group.members.includes(item.assistant_id))
    .map((item) => ({ value: item.assistant_id, label: item.name }));
  return (
    <InfoPanelShell mode={mode} aria_label="群信息">
      <div className={styles.scroll}>
        <section className={styles.profile} aria-label="群资料">
          <div className={styles.identity}>
            <span className={styles.avatar}><GroupAvatar group={group} /></span>
            <TextInput
              aria-label="群名称"
              placeholder="群名称"
              maxLength={40}
              value={name}
              disabled={!online || busy}
              onChange={(event) => setName(event.target.value)}
              onBlur={rename}
              onKeyDown={(event) => {
                if (event.key === 'Enter') event.currentTarget.blur();
                if (event.key === 'Escape') setName(group.name);
              }}
            />
          </div>
        </section>
        <section className={styles.section} aria-label="群成员">
          <header className={styles.section_header}>
            <h3>成员 ({group.members.length + 1})</h3>
            <SelectionPopover
              aria_label="添加成员"
              title="添加成员"
              open={adding}
              on_open_change={setAdding}
              on_select={(id) => {
                setAdding(false);
                void update({ add: [id] });
              }}
              options={candidates}
              selected=""
              disabled={!online || busy || !candidates.length}
              trigger_variant="unstyled"
              trigger_class_name={styles.link}
              trigger_content={<><Icon name="plus" size={14} />添加</>}
            />
          </header>
          <ul className={styles.members}>
            <li>
              <span className={styles.member_face}><Icon name="user" size={16} /></span>
              <span>我</span>
            </li>
            {group.members.map((id) => {
              const item = store.items.find((assistant) => assistant.assistant_id === id);
              const label = item?.name ?? '已删除的助理';
              return (
                <li key={id}>
                  <span className={styles.member_face}>{item ? <Avatar item={item} /> : <Icon name="bot" size={16} />}</span>
                  <span title={label}>{label}</span>
                  <InlineIconButton icon="x" size={14} label={'移出 ' + label} disabled={!online || busy}
                    onClick={() => void update({ remove: [id] })} />
                </li>
              );
            })}
          </ul>
          {error && <p role="alert" className={styles.error}>{error}</p>}
        </section>
        <section className={styles.section}>
          <button type="button" className={styles.danger_button} disabled={!online}
            onClick={() => store.openDialog({ kind: 'dissolve_group', id: group.group_id })}>
            解散群聊
          </button>
        </section>
      </div>
    </InfoPanelShell>
  );
});
