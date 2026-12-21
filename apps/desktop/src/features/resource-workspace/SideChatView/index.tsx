import { observer } from "mobx-react-lite";
import { useEffect } from "react";
import { Icon } from "../../../components/Icon";
import { Tooltip } from "../../../components/Tooltip";
import { useRootStore } from "../../../stores/RootStoreContext";
import { ComposerDock } from "../../composer/ComposerDock";
import { ConversationView } from "../../conversation/ConversationView";
import { EmptyConversation } from "../../conversation/ConversationView/MessageViews";
import type { SideChatController } from "../SideChatController";
import styles from "./index.module.scss";

/** 右侧栏副对话容器：直接复用主会话的 ConversationView + ComposerDock，保证视觉与交互 100% 一致。 */
export const SideChatView = observer(function SideChatView(props: Readonly<{
  controller: SideChatController;
  active: boolean;
}>) {
  const store = useRootStore();
  const { controller } = props;
  const session_id = controller.session_id;
  const has_parent_template = Boolean(
    controller.parent_session_id && store.projection.session_views.has(controller.parent_session_id),
  );
  const ready_for_composer = Boolean(session_id || has_parent_template);

  useEffect(() => {
    if (!session_id) return;
    return store.watchSideChatSession(session_id);
  }, [store, session_id]);

  useEffect(() => {
    // 已有父会话视图时采用延迟 Fork，避免打开长会话副对话时阻塞 UI；仅空白草稿场景才自动建空会话。
    if (!session_id && !has_parent_template && !controller.initializing && !controller.error && store.connection.state === "connected") {
      void store.materializeSubordinateSideChat(controller);
    }
  }, [controller, controller.error, controller.initializing, has_parent_template, session_id, store, store.connection.state]);

  return (
    <section className={styles.root} data-conversation-area data-side-chat-id={controller.id}>
      {ready_for_composer ? (
        <header className={styles.header}>
          <div className={styles.header_actions}>
            {controller.ephemeral && (
              <Tooltip content="保留为独立会话（关闭标签后不自动释放）">
                <button
                  aria-label="保留为独立会话"
                  className={styles.icon_action}
                  onClick={() => store.promoteSideChat(controller)}
                  type="button"
                >
                  <Icon name="pin-outline" size={14} />
                </button>
              </Tooltip>
            )}
            <Tooltip content="与主窗口会话互换位置">
              <button
                aria-label="与主窗口会话互换"
                className={styles.icon_action}
                onClick={() => void store.swapSideChatWithMain(controller)}
                type="button"
              >
                <Icon name="sort" size={14} />
              </button>
            </Tooltip>
          </div>
        </header>
      ) : <div className={styles.header_spacer} />}

      <div className={styles.conversation_content}>
        {session_id ? (
          <ConversationView
            collapse_inherited={controller.ephemeral}
            empty_override={null}
            session_id={session_id}
          />
        ) : controller.error ? (
          <EmptyConversation
            detail={controller.error}
            on_retry={() => void store.materializeSubordinateSideChat(controller)}
            title="创建副对话失败"
          />
        ) : null}
      </div>

      <div className={styles.composer_slot}>
        {ready_for_composer && (
          <ComposerDock
            draft_owner_key={`side-tab:${controller.id}`}
            ensure_session={() => store.materializeSubordinateSideChat(controller)}
            fallback_session_id={controller.parent_session_id}
            pending_session={controller.initializing}
            session_id={session_id}
          />
        )}
      </div>
    </section>
  );
});
