import { useEffect, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantContactSnapshot, AssistantListItem } from '@ez-assistant/protocol';
import { PresenceBoundary } from '../../../../components/Presence';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { MemorySettingsStore } from '../../../../stores/MemorySettingsStore';
import { PinnedMemoryList } from '../../../memory';
import { SessionActionDialog } from '../../../sessions/SessionActionDialog';
import panelStyles from '../index.module.scss';
import styles from './index.module.scss';

/**
 * 一位联系人或一个群的分身记忆（v0.37.2 F01）。权威状态在 Host，本视图只持有命令结果；
 * 增删改与清空立即生效，分身下一次执行时按新内容表现。
 */
export const ContactMemoryView = observer(function ContactMemoryView({
  item,
  contact,
}: {
  item: AssistantListItem;
  contact: AssistantContactSnapshot;
}) {
  const { assistants } = useRootStore();
  // 每位联系人一个范围；切换联系人时由调用方按 key 重建本视图。
  const [store] = useState(
    () =>
      new MemorySettingsStore({
        get_client: () => assistants.client,
        assistant_id: item.assistant_id,
        contact_id: contact.contact_id,
      }),
  );
  const [clearing, setClearing] = useState(false);
  const online = !!assistants.client;
  useEffect(() => {
    void store.load();
  }, [store, online]);
  const count = store.collection?.items.length ?? 0;
  const pending = store.pending_action === 'pinned:clear';

  async function confirmClear() {
    if (await store.clearContactMemories()) setClearing(false);
  }

  return (
    <div className={`${panelStyles.scroll} ${styles.memory}`}>
      <PinnedMemoryList
        store={store}
        description={`只有接待${contact.group_reception ? '这个群' : '这位联系人'}的分身能看到，分身也会自己记下和修改。`}
      />
      {count > 0 && (
        <div className={styles.footer}>
          <button type="button" className={panelStyles.danger_button} disabled={!online} onClick={() => setClearing(true)}>
            全部清空
          </button>
        </div>
      )}
      <PresenceBoundary present={clearing}>
        {clearing && (
          <SessionActionDialog
            confirm_label="全部清空"
            is_danger
            is_pending={pending}
            on_cancel={() => setClearing(false)}
            on_confirm={() => void confirmClear()}
            title={`清空「${contact.display_name}」的全部分身记忆？`}
          >
            <p>清空后分身不再记得这些内容，无法恢复。</p>
          </SessionActionDialog>
        )}
      </PresenceBoundary>
    </div>
  );
});
