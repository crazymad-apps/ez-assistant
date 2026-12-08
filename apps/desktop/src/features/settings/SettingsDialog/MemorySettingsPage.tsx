import { observer } from "mobx-react-lite";
import { useEffect, useState } from "react";
import { Icon } from "../../../components/Icon";
import { useRootStore } from "../../../stores/RootStoreContext";
import { PinnedMemoryList } from "../../memory";
import { SettingsPageContainer } from "./SettingsPageContainer";
import styles from "./index.module.scss";

type Props = Readonly<{ onDirtyChange: (dirty: boolean) => void }>;

export const MemorySettingsPage = observer(function MemorySettingsPage(props: Props) {
  const memory_store = useRootStore().memory_settings;
  const { onDirtyChange } = props;
  const [persona_content, setPersonaContent] = useState("");
  const [persona_dirty, setPersonaDirty] = useState(false);
  const [memory_editing, setMemoryEditing] = useState(false);
  const persona = memory_store.persona;

  useEffect(() => {
    if (!persona || persona_dirty) return;
    setPersonaContent(persona.enabled ? persona.content : "");
  }, [persona, persona_dirty]);

  useEffect(() => {
    onDirtyChange(persona_dirty || memory_editing);
    return () => onDirtyChange(false);
  }, [memory_editing, onDirtyChange, persona_dirty]);

  async function savePersona() {
    const saved = await memory_store.savePersona(persona_content);
    if (saved) setPersonaDirty(false);
  }

  const persona_bytes = new TextEncoder().encode(persona_content).length;
  const persona_limit = memory_store.capabilities?.max_persona_bytes ?? 0;

  return (
    <SettingsPageContainer
      actions={(
        <button disabled={memory_store.loading} onClick={() => void memory_store.load()} type="button">
          <Icon name="refresh" size={14} />重新加载
        </button>
      )}
      title="记忆"
    >

      <article className={styles.memory_persona}>
        <div className={styles.memory_section_header}>
          <div>
            <h4>全局身份</h4>
            <p>协作模式中它是谁、怎样回答。助理使用各自的工作说明。修改后从下一次发送消息起生效。</p>
          </div>
        </div>
        <textarea
          aria-label="全局身份内容"
          maxLength={persona_limit || undefined}
          onChange={(event) => {
            setPersonaContent(event.currentTarget.value);
            setPersonaDirty(true);
          }}
          placeholder="留空时使用默认身份。例如：你是我的工作伙伴，默认使用简体中文，结论优先。"
          value={persona_content}
        />
        <div className={styles.memory_persona_footer}>
          <span>{persona_bytes}{persona_limit ? ` / ${persona_limit}` : ""} 字节</span>
          <button
            disabled={!persona_content}
            onClick={() => {
              setPersonaContent("");
              setPersonaDirty(true);
            }}
            type="button"
          >恢复默认</button>
          <button
            className={styles.primary_button}
            disabled={!persona || !persona_dirty || memory_store.pending_action === "persona:save" || persona_bytes > persona_limit}
            onClick={() => void savePersona()}
            type="button"
          >保存</button>
        </div>
      </article>

      <PinnedMemoryList
        description="协作模式和所有助理都能看到，助理只能读取。"
        heading="全局记忆"
        on_editing_change={setMemoryEditing} store={memory_store} />
    </SettingsPageContainer>
  );
});
