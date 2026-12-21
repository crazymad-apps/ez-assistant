import type { SidebarScope } from "../../../stores/SidebarOrderStore";
import { observer } from "mobx-react-lite";
import type { SessionSummary } from "@ez-assistant/protocol";
import { useRootStore } from "../../../stores/RootStoreContext";
import { sessionTime } from "../sessionFormatters";
import { SessionSidebarRow } from "./SessionSidebarRow";
import styles from "./index.module.scss";

export const SessionList = observer(function SessionList(props: Readonly<{
  scope?: SidebarScope;
  target_device?: string | null;
  id?: string;
  indent?: "nested" | "root";
  sessions: readonly SessionSummary[];
}>) {
  const store = useRootStore();
  const target = props.target_device === undefined ? store.network.browsing_device : props.target_device;
  const execution = target ? store.network.contexts.get(target)?.live_execution : store.local_live_execution;

  const visible_sessions = props.sessions.filter((session) => !store.isEphemeralSideChat(session.session_id));
  const sessions = props.scope
    ? store.sidebar_order.rows(props.scope, visible_sessions, (session) => session.session_id)
    : visible_sessions;
  const scope_attr = props.scope ? JSON.stringify(props.scope) : undefined;
  const aria_busy = props.scope ? store.sidebar_order.isPending(props.scope) : undefined;
  const can_pin_list = (store.local_files.desktop || (target === null && !store.remote_device))
    && store.sidebar_navigation.list_mode === "active";

  return (
    <div className={styles.session_list} data-indent={props.indent ?? "nested"} id={props.id}>
      {sessions.map((session) => {
        const pinned = store.isSessionPinned(session, target);
        const workspace_label = session.workspace_id
          ? store.sidebar_projection.application?.workspaces.find((workspace) => workspace.workspace_id === session.workspace_id)?.label ?? "项目"
          : "无项目";
        return (
          <SessionSidebarRow
            animate_title
            aria_busy={aria_busy}
            can_pin={can_pin_list && session.role !== "controller"}
            device={target}
            is_pinned={pinned}
            item_attr={props.scope ? session.session_id : undefined}
            key={session.session_id}
            on_select={() => void store.selectSession(session.session_id, target)}
            on_toggle_pin={() => void store.setSessionPinned(session.session_id, !pinned, target)}
            pin_disabled={
              store.sidebar_connection.state !== "connected"
              || store.pending_session_action
              || (store.local_files.desktop && (store.pins.busy || !store.pins.value.imported))
            }
            running={Boolean(execution?.activeRunId(session.session_id, session.active_run_id))}
            scope_attr={scope_attr}
            selected={store.navigation.target_device === target && store.navigation.selected_session_id === session.session_id}
            session={session}
            session_id={session.session_id}
            time_label={sessionTime(session)}
            title={session.title}
            tooltip={`${session.title} · ${workspace_label}`}
          />
        );
      })}
    </div>
  );
});
