import { observer } from 'mobx-react-lite';
import type { AssistantGroupMessage, AssistantGroupSnapshot } from '@ez-assistant/protocol';
import { Icon } from '../../components/Icon';
import { InlineIconButton } from '../../components/InlineIconButton';
import { useRootStore } from '../../stores/RootStoreContext';
import { Avatar, shortTime } from './AssistantList';
import { chatExcerpt } from './AssistantStore';
import styles from './assistant.module.scss';

/** 群头像：最多四位成员的头像拼成一格（没有头像的成员显示名称首字）；没有成员时显示群图标。 */
export const GroupAvatar = observer(function GroupAvatar({ group }: { group: AssistantGroupSnapshot }) {
  const { assistants } = useRootStore();
  const members = group.members.slice(0, 4)
    .map((id) => assistants.items.find((item) => item.assistant_id === id))
    .filter((item) => item !== undefined);
  return (
    <span className={styles.group_avatar} aria-hidden="true" data-count={members.length}>
      {members.length ? members.map((item) => <Avatar key={item.assistant_id} item={item} />)
        : <Icon name="users" size={18} />}
    </span>
  );
});

/** 群消息的发言人名称：主人为“我”，已删除的助理显示为“已删除的助理”。 */
export function useSpeakerName() {
  const { assistants } = useRootStore();
  return (message: Pick<AssistantGroupMessage, 'sender'>) => {
    if (message.sender.type === 'owner') return '我';
    const id = message.sender.assistant_id;
    return assistants.items.find((item) => item.assistant_id === id)?.name ?? '已删除的助理';
  };
}

/** 左栏「群聊」分区，位于助理列表上方，按最近消息排序（Runtime 已排好）。 */
export const GroupList = observer(function GroupList({ on_select }: { on_select(): void }) {
  const { assistants } = useRootStore();
  const groups = assistants.groups;
  const speaker = useSpeakerName();
  return (
    <nav aria-label="群聊列表" className={styles.list}>
      <div className={styles.list_heading}>
        <h2>群聊</h2>
        <InlineIconButton icon="plus" size={15} label="新建群聊" disabled={!assistants.client}
          onClick={() => assistants.openDialog({ kind: 'create_group' })} />
      </div>
      {groups.error && (
        <p role="alert">
          {groups.error} <button onClick={groups.list}>重试</button>
        </p>
      )}
      {groups.items.map((group) => {
        const last = group.last_message;
        return (
          <button
            key={group.group_id}
            className={styles.row_main}
            aria-current={assistants.selected_group === group.group_id ? 'page' : undefined}
            onClick={() => {
              assistants.selectGroup(group.group_id);
              on_select();
            }}
          >
            <GroupAvatar group={group} />
            <span className={styles.row_text}>
              <strong title={group.name}>{group.name}</strong>
              <small>{last ? speaker(last) + '：' + chatExcerpt(last) : '暂无消息'}</small>
            </span>
            <span className={styles.row_side}>
              <time>{shortTime(last?.created_at_ms ?? group.created_at_ms)}</time>
            </span>
          </button>
        );
      })}
    </nav>
  );
});
