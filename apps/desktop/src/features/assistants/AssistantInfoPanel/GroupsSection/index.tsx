import { useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantChannelReception, AssistantContactSnapshot, AssistantListItem } from '@ez-assistant/protocol';
import { ContextMenu, type ContextMenuLocation } from '../../../../components/ContextMenu';
import { Icon } from '../../../../components/Icon';
import { InlineIconButton } from '../../../../components/InlineIconButton';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { failureMessage } from '../../AssistantStore';
import { platformName } from '../ChannelsSection/display';
import contactStyles from '../ContactsSection/index.module.scss';
import panelStyles from '../index.module.scss';
import { ReceptionDialog } from '../ReceptionDialog';
import styles from './index.module.scss';

/** 有人 @ 过助理的群。每个群单独停用和设置，列表由联系人区读取后传入。 */
export const GroupsSection = observer(function GroupsSection({
  item,
  groups,
  open,
  on_changed,
}: {
  item: AssistantListItem;
  groups: AssistantContactSnapshot[];
  open(group: AssistantContactSnapshot): void;
  on_changed(contacts: AssistantContactSnapshot[]): void;
}) {
  const client = useRootStore().assistants.client;
  const [menu, setMenu] = useState<{ group: AssistantContactSnapshot; location: ContextMenuLocation } | null>(null);
  const [editing, setEditing] = useState<AssistantContactSnapshot | null>(null);
  const [error, setError] = useState('');
  async function update(group: AssistantContactSnapshot, reception: AssistantChannelReception) {
    const result = await client?.assistantChannelCommand({
      type: 'update_group_reception',
      payload: { contact_id: group.contact_id, reception },
    });
    if (result?.type === 'update_group_reception') on_changed(result.payload.contacts);
  }
  async function toggle(group: AssistantContactSnapshot) {
    if (!group.group_reception) return;
    setError('');
    try {
      await update(group, { ...group.group_reception, enabled: !group.group_reception.enabled });
    } catch (cause) {
      setError(failureMessage(cause));
    }
  }
  return (
    <section className={panelStyles.section} aria-label="群聊">
      <header className={panelStyles.section_header}>
        <h3>群聊</h3>
      </header>
      <ul className={contactStyles.contacts}>
        {groups.map((group) => (
          <li
            key={group.contact_id}
            className={styles.group}
            onContextMenu={(event) => {
              event.preventDefault();
              setMenu({ group, location: { x: event.clientX, y: event.clientY } });
            }}
          >
            <button type="button" className={contactStyles.contact} onClick={() => open(group)}>
              <span className={contactStyles.contact_icon} aria-hidden="true">
                <Icon name="messages" size={14} />
              </span>
              <span className={contactStyles.contact_body}>
                <span className={contactStyles.contact_name}>{group.display_name}</span>
                <small>
                  {platformName[group.platform]} · {group.group_reception?.enabled ? '已启用' : '已停用'}
                </small>
              </span>
            </button>
            <InlineIconButton
              icon="more"
              label={'更多操作 ' + group.display_name}
              disabled={!client}
              onClick={(event) => {
                const bounds = event.currentTarget.getBoundingClientRect();
                setMenu({ group, location: { x: bounds.right - 120, y: bounds.bottom + 4 } });
              }}
            />
          </li>
        ))}
      </ul>
      {error && (
        <p role="alert" className={panelStyles.error}>
          {error}
        </p>
      )}
      {menu && (
        <ContextMenu
          aria_label="群操作"
          location={menu.location}
          on_close={() => setMenu(null)}
          items={[
            {
              label: menu.group.group_reception?.enabled ? '停用' : '启用',
              disabled: !client,
              on_select: () => void toggle(menu.group),
            },
            { label: '接待设置', disabled: !client, on_select: () => setEditing(menu.group) },
          ]}
        />
      )}
      {editing?.group_reception && (
        <ReceptionDialog
          initial={editing.group_reception}
          platform={editing.platform}
          group_name={editing.display_name}
          capabilities={item.capabilities}
          on_close={() => setEditing(null)}
          save={async (reception) => {
            await update(editing, reception);
            setEditing(null);
          }}
        />
      )}
    </section>
  );
});
