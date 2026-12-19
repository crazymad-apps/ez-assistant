import { AssistantView } from "../../features/assistants/AssistantView";
import { AssistantDialogs } from "../../features/assistants/AssistantDialogs";
import { AssistantSettingsPage } from "../../features/assistants/AssistantSettingsPage";
import { AssistantDebugView } from "../../features/assistants/AssistantDebug";
import { AssistantInfoPanel } from "../../features/assistants/AssistantInfoPanel";
import { GroupInfoPanel } from "../../features/assistants/AssistantInfoPanel/GroupInfoPanel";
import { GroupView } from "../../features/assistants/GroupView";
import { ConnectionNotice } from "../../components/ConnectionNotice";
import { MokiWanderProvider } from "../../components/MokiWander";
import { useAppMessage } from "../../components/AppMessage";
import { DesktopWindowControls } from "../../features/desktop-lifecycle/DesktopWindowControls";
import { HostDirectoryDialog } from "../../features/workspaces/HostDirectoryDialog";
import { observer } from "mobx-react-lite";
import { useEffect, useLayoutEffect, useRef, useState, type CSSProperties } from "react";
import { usePresence } from "../../components/Presence";
import { ResourceWorkspace } from "../../features/resource-workspace/ResourceWorkspace";
import { DesktopLifecycleDialog } from "../../features/desktop-lifecycle/DesktopLifecycleDialog";
import { ComposerDock } from "../../features/composer/ComposerDock";
import { ConversationView } from "../../features/conversation/ConversationView";
import { SettingsDialog } from "../../features/settings/SettingsDialog";
import { SchedulesPage } from "../../features/schedules/SchedulesPage";
import { SessionSidebar } from "../../features/sessions/SessionSidebar";
import { SessionSearchDialog } from "../../features/sessions/SessionSearchDialog";
import { ConversationSearchDialog } from "../../features/sessions/ConversationSearchDialog";
import { WorkspaceEditorDialog } from "../../features/workspaces/WorkspaceEditorDialog";
import {
  getDesktopPlatform,
  isDesktopWindowFullscreen,
  listenDesktopWindowFullscreen,
  type DesktopPlatform,
} from "../../native-bridge/desktopLifecycle";
import { useRootStore } from "../../stores/RootStoreContext";
import {
  LEFT_SIDEBAR_DEFAULT_WIDTH,
  LEFT_SIDEBAR_MIN_WIDTH,
  RIGHT_SIDEBAR_MIN_WIDTH,
} from "../../stores/NavigationStore";
import { ChildTaskSubheader } from "./ChildTaskSubheader";
import { SessionHeader } from "./SessionHeader";
import styles from "./index.module.scss";

export const AppShell = observer(function AppShell() {
  const store = useRootStore();
  const show_message = useAppMessage();
  const [desktop_platform, setDesktopPlatform] = useState<DesktopPlatform>("unsupported");
  const [schedules_open, setSchedulesOpen] = useState(false);
  const [search_dialog_open, setSearchDialogOpen] = useState(false);
  const [conversation_navigation_slot, setConversationNavigationSlot] = useState<HTMLDivElement | null>(null);
  const application = store.projection.application;
  const connection = store.local_connection.state === "connected" ? store.connection : store.local_connection;
  const session_id = store.navigation.selected_session_id;
  const session = store.projection.sessionSummary(session_id);
  const navigation = store.navigation;
  const workspace_editor_presence = usePresence(store.workspace_editor !== null, 120);
  const retained_workspace_editor_ref = useRef(store.workspace_editor);
  const overlay_root_ref = useRef<HTMLDivElement>(null);
  if (store.workspace_editor) retained_workspace_editor_ref.current = store.workspace_editor;

  useEffect(() => {
    let active = true;
    let unlisten_fullscreen: (() => void) | undefined;
    const timers: number[] = [];

    const applyFullscreen = (fullscreen: boolean) => {
      if (!active) return;
      document.documentElement.dataset.windowFullscreen = fullscreen ? "true" : "false";
    };

    const syncFullscreen = () => {
      void isDesktopWindowFullscreen()
        .then(applyFullscreen)
        .catch(() => undefined);
    };

    const handleResize = () => {
      syncFullscreen();
      // macOS 原生全屏过渡动画结束后再复核一次，避免 Resize 早于 styleMask 切换。
      timers.push(window.setTimeout(syncFullscreen, 200));
      timers.push(window.setTimeout(syncFullscreen, 650));
    };

    void getDesktopPlatform().then((platform) => {
      if (!active) return;
      document.documentElement.dataset.platform = platform;
      setDesktopPlatform(platform);
      if (platform === "macos") {
        syncFullscreen();
        void listenDesktopWindowFullscreen(applyFullscreen)
          .then((unlisten) => {
            if (active) unlisten_fullscreen = unlisten;
            else unlisten();
          })
          .catch(() => undefined);
        window.addEventListener("resize", handleResize);
      } else {
        delete document.documentElement.dataset.windowFullscreen;
      }
    });

    return () => {
      active = false;
      unlisten_fullscreen?.();
      window.removeEventListener("resize", handleResize);
      for (const id of timers) window.clearTimeout(id);
    };
  }, [navigation]);

  useLayoutEffect(() => {
    function updateViewportWidth() {
      navigation.setViewportWidth(Math.max(document.documentElement.clientWidth, window.innerWidth));
    }
    updateViewportWidth();
    window.addEventListener("resize", updateViewportWidth);
    return () => window.removeEventListener("resize", updateViewportWidth);
  }, [navigation]);

  const assistant_mode = store.assistants.mode === "assistant";
  const assistant_settings = store.assistants.settings;
  // 定时任务页和新建助理不显示右侧栏；编辑助理时右侧栏保持原样。
  const right_slot_hidden = schedules_open || assistant_settings?.kind === "create";
  // 助理右侧栏与资源栏共用右侧栏位：宽度足够时并排，否则以覆盖层显示。
  // 选中群时中栏与右侧栏显示群，否则显示助理；两者共用同一个右侧栏展开状态。
  const active_group = store.assistants.selected_group ? store.assistants.active_group : undefined;
  const group_selected = Boolean(store.assistants.selected_group);
  const assistant_panel = assistant_mode && !right_slot_hidden && navigation.assistant_panel_open
    && (group_selected ? Boolean(active_group) : Boolean(store.assistants.active) && !store.assistants.deleted);
  const assistant_panel_inline = assistant_panel && navigation.effective_right_sidebar_open;
  let assistant_panel_mode: "inline" | "overlay" | "hidden" = "hidden";
  if (assistant_panel_inline) assistant_panel_mode = "inline";
  // 窄窗口的覆盖层会挡住设置页，编辑期间先收起。
  else if (assistant_panel && !assistant_settings) assistant_panel_mode = "overlay";
  const right_slot_open = assistant_mode ? assistant_panel_inline
    : !right_slot_hidden && navigation.effective_right_sidebar_open;
  let resource_workspace_mode: "inline" | "overlay" | "hidden" = "hidden";
  if (!assistant_mode && !right_slot_hidden) {
    if (navigation.effective_right_sidebar_open) resource_workspace_mode = "inline";
    else if (navigation.right_sidebar_overlay_open) resource_workspace_mode = "overlay";
  }
  const assistant_revision = store.assistants.navigation_revision;
  useEffect(() => { if (assistant_revision) setSchedulesOpen(false); }, [assistant_revision]);
  const assistant_client = store.local_connection.state === "connected" ? store.local_runtime_client : null;
  useEffect(() => {
    store.assistants.connect(assistant_client);
    store.plugin_operations.connect(assistant_client);
    const unsubscribe_assistants = assistant_client && store.subscribeRuntimeEvents(assistant_client, store.assistants.observe);
    const unsubscribe_plugins = assistant_client && store.subscribeRuntimeEvents(assistant_client, store.plugin_operations.observeEvent);
    return () => {
      unsubscribe_assistants?.();
      unsubscribe_plugins?.();
      store.assistants.connect(null);
      store.plugin_operations.connect(null);
    };
  }, [store, assistant_client]);
  const pending_plugin_notice = store.plugin_operations.notifications[0];
  useEffect(() => {
    if (!pending_plugin_notice) return;
    show_message(pending_plugin_notice.text, pending_plugin_notice.kind);
    store.plugin_operations.consumeNotification(pending_plugin_notice.id);
  }, [pending_plugin_notice, show_message, store]);
  const sidebar_expanded = navigation.effective_left_sidebar_open;
  const can_moki_wander = sidebar_expanded
    && !assistant_settings
    && !store.settings.is_open
    && !search_dialog_open
    && !store.directory_picker
    && !store.workspace_editor;
  const assistant_debug = store.assistants.debug_open && store.assistants.debug_switch.enabled;
  function assistantMiddle() {
    if (group_selected) return <GroupView />;
    return assistant_debug ? <AssistantDebugView /> : <AssistantView />;
  }

  return (
    <MokiWanderProvider canWander={can_moki_wander}>
    <main
      className={styles.app_shell}
      data-left-sidebar={sidebar_expanded}
      data-right-sidebar={right_slot_open}
      data-platform={desktop_platform}
      style={{
        "--ez-left-sidebar-width": `${navigation.left_sidebar_width}px`,
        "--ez-right-sidebar-width": `${navigation.effective_right_sidebar_width}px`,
      } as CSSProperties}
    >
      <div className={styles.app_body}>
        {assistant_settings ? <AssistantSettingsPage
          key={assistant_settings.kind === "edit" ? `edit:${assistant_settings.id}` : `create:${assistant_settings.agent?.name ?? ""}`}
          target={assistant_settings}
          sidebar_open={sidebar_expanded}
          resize_handle={sidebar_expanded && <SidebarResizeHandle side="left" />}
        /> : <SessionSidebar
          hidden={!sidebar_expanded}
          on_search={() => { setSchedulesOpen(false); setSearchDialogOpen(true); }}
          on_toggle={() => store.toggleLeftSidebar()}
          schedules_open={schedules_open}
          on_schedules={() => setSchedulesOpen(true)}
          on_conversation={() => setSchedulesOpen(false)}
        />}
        {!assistant_settings && sidebar_expanded && <SidebarResizeHandle side="left" />}
        {!assistant_settings && (schedules_open ? <SchedulesPage sidebar_open={sidebar_expanded}
          on_toggle_sidebar={() => store.toggleLeftSidebar()} on_close={() => setSchedulesOpen(false)} /> :
          assistant_mode ? assistantMiddle() : <section className={styles.conversation_area} data-conversation-area data-new-session={store.navigation.selected_draft_key !== null}>
          <div className={styles.conversation_headers} data-tauri-drag-region="deep">
            <SessionHeader on_search={() => setSearchDialogOpen(true)} on_toggle_sidebar={() => store.toggleLeftSidebar()} session={session} sidebar_open={sidebar_expanded} />
            <ChildTaskSubheader />
          </div>
          <div className={styles.connection_notice}>
            {connection.state !== "connected" && (application || store.remote_device) && (
              <ConnectionNotice>
                <span>{connection.error_message ?? "Runtime 连接不可用，当前内容为上次快照。"}</span>
                <button onClick={() => connection === store.local_connection ? store.retryLocalConnection() : store.retryConnection()} type="button">重新连接</button>
              </ConnectionNotice>
            )}
            {connection.state === "connected" && connection.center_available === false && (
              <ConnectionNotice role="status">
                <span>企业中心暂不可达，正在自动检查连接。本地会话仍可使用。</span>
              </ConnectionNotice>
            )}
            {store.remote_device && store.interaction_error && <ConnectionNotice role="alert">{store.interaction_error}</ConnectionNotice>}
          </div>
          <div className={styles.conversation_content}>
            <ConversationView key={navigation.target_device ?? "local"} navigation_slot={conversation_navigation_slot} />
          </div>
          <div className={styles.conversation_navigation_slot} ref={setConversationNavigationSlot} />
          <div className={styles.composer_slot}>
            {<ComposerDock key={navigation.target_device ?? "local"} read_only={store.navigation.selected_child_task_id !== null} />}
          </div>
        </section>)}
        {right_slot_open && <SidebarResizeHandle side="right" label={assistant_mode ? "助理信息栏" : undefined} />}
        {assistant_mode && !right_slot_hidden && active_group && (
          <GroupInfoPanel key={active_group.group_id} group={active_group} mode={assistant_panel_mode} />
        )}
        {assistant_mode && !right_slot_hidden && !group_selected && store.assistants.active && !store.assistants.deleted && (
          <AssistantInfoPanel
            key={store.assistants.active.assistant_id}
            item={store.assistants.active}
            mode={assistant_panel_mode}
          />
        )}
        {<ResourceWorkspace key={store.reading_device ?? "local"} mode={resource_workspace_mode} on_close_overlay={() => store.closeRightSidebarOverlay()} overlay_root_ref={overlay_root_ref} />}
      </div>
      <div className={styles.window_controls} data-app-title-bar>
        <DesktopWindowControls />
      </div>
      <SettingsDialog />
      <AssistantDialogs />
      <SessionSearchDialog key={store.network.browsing_device ?? "local"} on_close={() => setSearchDialogOpen(false)} open={search_dialog_open} />
      {store.directory_picker && <HostDirectoryDialog />}
      <DesktopLifecycleDialog />
      <ConversationSearchDialog />
      {workspace_editor_presence.mounted && retained_workspace_editor_ref.current && (
        <WorkspaceEditorDialog
          editor={retained_workspace_editor_ref.current}
          key={retained_workspace_editor_ref.current.mode === "create"
            ? `create:${retained_workspace_editor_ref.current.primary_directory}`
            : `edit:${retained_workspace_editor_ref.current.workspace_id}`}
          on_exit_transition_end={workspace_editor_presence.onTransitionEnd}
          presence_state={workspace_editor_presence.state}
        />
      )}
      <div id="overlay-root" ref={overlay_root_ref} />
    </main>
    </MokiWanderProvider>
  );
});

const SidebarResizeHandle = observer(function SidebarResizeHandle(props: Readonly<{
  side: "left" | "right";
  label?: string;
}>) {
  const store = useRootStore();
  const navigation = store.navigation;
  const handle_ref = useRef<HTMLDivElement>(null);
  const drag_ref = useRef<Readonly<{
    pointer_id: number;
    start_x: number;
    start_width: number;
  }> | null>(null);
  const [dragging, setDragging] = useState(false);
  const [announcement, setAnnouncement] = useState("");
  const width = props.side === "left" ? navigation.effective_left_sidebar_width : navigation.effective_right_sidebar_width;
  const minimum = props.side === "left" ? LEFT_SIDEBAR_MIN_WIDTH : RIGHT_SIDEBAR_MIN_WIDTH;
  const maximum = props.side === "left"
    ? navigation.left_sidebar_current_max_width
    : navigation.right_sidebar_current_max_width;
  const label = props.label ?? (props.side === "left" ? "会话栏" : "资源栏");

  function announce(next_width: number) {
    setAnnouncement(`${label}宽度 ${Math.round(next_width)} 像素`);
  }

  function finishDrag() {
    const drag = drag_ref.current;
    if (!drag) return;
    drag_ref.current = null;
    setDragging(false);
    delete document.documentElement.dataset.sidebarResizing;
    const handle = handle_ref.current;
    if (handle?.hasPointerCapture(drag.pointer_id)) {
      handle.releasePointerCapture(drag.pointer_id);
    }
    const next_width = props.side === "left"
      ? navigation.left_sidebar_width
      : navigation.effective_right_sidebar_width;
    store.setSidebarWidth(props.side, next_width, true);
    announce(next_width);
  }

  useEffect(() => {
    if (!dragging) return undefined;
    window.addEventListener("blur", finishDrag);
    return () => window.removeEventListener("blur", finishDrag);
  });

  useEffect(() => () => {
    const drag = drag_ref.current;
    if (!drag) return;
    drag_ref.current = null;
    delete document.documentElement.dataset.sidebarResizing;
    const handle = handle_ref.current;
    if (handle?.hasPointerCapture(drag.pointer_id)) handle.releasePointerCapture(drag.pointer_id);
  }, []);

  function updateFromPointer(client_x: number) {
    const drag = drag_ref.current;
    if (!drag) return;
    const delta = client_x - drag.start_x;
    store.setSidebarWidth(props.side, drag.start_width + (props.side === "left" ? delta : -delta));
  }

  function updateFromKeyboard(event: React.KeyboardEvent<HTMLDivElement>) {
    const step = event.shiftKey ? 24 : 8;
    let next_width: number | null = null;
    if (event.key === "Home") next_width = minimum;
    if (event.key === "End") next_width = maximum;
    if (event.key === "ArrowLeft") next_width = width + (props.side === "left" ? -step : step);
    if (event.key === "ArrowRight") next_width = width + (props.side === "left" ? step : -step);
    if (next_width === null) return;
    event.preventDefault();
    store.setSidebarWidth(props.side, next_width, true);
    announce(props.side === "left" ? navigation.left_sidebar_width : navigation.effective_right_sidebar_width);
  }

  return (
    <>
      <div
        aria-label={`调整${label}宽度`}
        aria-orientation="vertical"
        aria-valuemax={maximum}
        aria-valuemin={minimum}
        aria-valuenow={width}
        className={styles.sidebar_resize_handle}
        data-dragging={dragging}
        data-side={props.side}
        onDoubleClick={() => {
          store.resetSidebarWidth(props.side);
          announce(props.side === "left" ? LEFT_SIDEBAR_DEFAULT_WIDTH : navigation.effective_right_sidebar_width);
        }}
        onKeyDown={updateFromKeyboard}
        onLostPointerCapture={finishDrag}
        onPointerCancel={finishDrag}
        onPointerDown={(event) => {
          if (event.button !== 0) return;
          event.preventDefault();
          drag_ref.current = { pointer_id: event.pointerId, start_x: event.clientX, start_width: width };
          event.currentTarget.setPointerCapture(event.pointerId);
          document.documentElement.dataset.sidebarResizing = props.side;
          setDragging(true);
        }}
        onPointerMove={(event) => updateFromPointer(event.clientX)}
        onPointerUp={finishDrag}
        ref={handle_ref}
        role="separator"
        tabIndex={0}
      />
      <span aria-live="polite" className={styles.sr_only} role="status">{announcement}</span>
    </>
  );
});
