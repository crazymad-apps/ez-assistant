import { observer } from "mobx-react-lite";
import { MokiCharacter } from "../../../components/MokiBrand";
import { useRootStore } from "../../../stores/RootStoreContext";
import { workspaceDisplayName } from "../../sessions/sessionFormatters";
import styles from "./index.module.scss";

export const ConversationPlaceholder = observer(function ConversationPlaceholder() {
  const store = useRootStore();
  const application = store.projection.application;
  const session_id = store.navigation.selected_session_id;
  const session = store.projection.sessionSummary(session_id);
  const workspace = store.projection.workspaceSummary(session?.workspace_id);
  const first_active_workspace = application?.workspaces.find(
    (item) => item.lifecycle === "active",
  );

  if (!application) {
    const is_connecting = ["booting", "starting_runtime", "connecting", "reconnecting"].includes(
      store.connection.state,
    );
    return (
      <div className={styles.state_panel} role="status">
        <MokiCharacter
          alt=""
          className={styles.state_mascot}
          size={68}
          variant={is_connecting ? "thinking" : "idle"}
        />
        <strong>{is_connecting ? "正在连接本地运行时" : "运行时暂不可用"}</strong>
        <span>{store.connection.error_message ?? "读取工作区与会话…"}</span>
      </div>
    );
  }

  if (!session) {
    return (
      <div className={styles.state_panel}>
        <MokiCharacter alt="" className={styles.state_mascot} size={68} variant="wave" />
        <strong>开始新会话</strong>
        <span>选择一个工作区新建会话。</span>
        <button
          disabled={
            store.connection.state !== "connected" ||
            store.pending_session_action ||
            store.pending_workspace_action
          }
          onClick={() => store.openNewSessionDraft(first_active_workspace?.workspace_id ?? null)}
          type="button"
        >
          新对话
        </button>
      </div>
    );
  }

  return (
    <div className={styles.state_panel}>
      <MokiCharacter alt="" className={styles.state_mascot} size={68} variant="idle" />
      <strong>{session.message_count === 0 ? "开始新会话" : "会话已载入"}</strong>
      <span>
        {workspace ? `工作区 · ${workspaceDisplayName(workspace.user_directory)}` : "未绑定工作区"}
      </span>
      {session.message_count > 0 && <small>消息列表将在 M3 接入正式分页投影。</small>}
    </div>
  );
});
