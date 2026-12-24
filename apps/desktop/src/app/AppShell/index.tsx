import { AssistantView } from "../../features/assistants/AssistantView";
import { AssistantDialogs } from "../../features/assistants/AssistantDialogs";
import { AssistantSettingsPage } from "../../features/assistants/AssistantSettingsPage";
import { AssistantDebugView } from "../../features/assistants/AssistantDebug";
import { AssistantInfoPanel } from "../../features/assistants/AssistantInfoPanel";
import { GroupInfoPanel } from "../../features/assistants/AssistantInfoPanel/GroupInfoPanel";
import { GroupView } from "../../features/assistants/GroupView";
import { ConnectionNotice } from "../../components/ConnectionNotice";
import { getAppBrand } from "../../brand";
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
import { PluginSettingsPage } from "../../features/settings/SettingsDialog/PluginSettingsPage";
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
  CONVERSATION_MIN_WIDTH,
  LEFT_SIDEBAR_DEFAULT_WIDTH,
  LEFT_SIDEBAR_MIN_WIDTH,
  RIGHT_SIDEBAR_MIN_WIDTH,
  type WorkspacePaneOrder,
} from "../../stores/NavigationStore";
import { ChildTaskSubheader } from "./ChildTaskSubheader";
import { SessionHeader } from "./SessionHeader";
import { usePaneSwapDrag } from "./usePaneSwapDrag";
import { Icon } from "../../components/Icon";
import styles from "./index.module.scss";

export const AppShell = observer(function AppShell() {
  const store = useRootStore();
  const show_message = useAppMessage();
  const [desktop_platform, setDesktopPlatform] = useState<DesktopPlatform>("unsupported");
  const [schedules_open, setSchedulesOpen] = useState(false);
  const [plugins_open, setPluginsOpen] = useState(false);
  const [plugins_reset_revision, setPluginsResetRevision] = useState(0);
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
  const app_body_ref = useRef<HTMLDivElement>(null);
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
  // 定时任务页、插件页和新建助理不显示右侧栏；编辑助理时右侧栏保持原样。
  const right_slot_hidden = schedules_open || plugins_open || assistant_settings?.kind === "create";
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
  useEffect(() => {
    if (assistant_revision) {
      setSchedulesOpen(false);
      setPluginsOpen(false);
    }
  }, [assistant_revision]);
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
  const brand = getAppBrand();
  const sidebar_expanded = navigation.effective_left_sidebar_open;
  const workbench_inline = resource_workspace_mode === "inline";
  const main_pane_hidden = !assistant_mode && !right_slot_hidden && navigation.effective_main_pane_hidden;
  const can_swap_panes = !assistant_mode && !right_slot_hidden && workbench_inline && !main_pane_hidden;
  const pane_order: WorkspacePaneOrder = can_swap_panes ? navigation.pane_order : "chat-first";
  const workbench_is_leftmost = workbench_inline && (main_pane_hidden || pane_order === "workbench-first");
  const chat_is_leftmost = !main_pane_hidden && !workbench_is_leftmost;
  const left_offset_px = sidebar_expanded ? navigation.effective_left_sidebar_width : 0;
  const { drag_state: pane_drag, startPaneDrag } = usePaneSwapDrag({
    enabled: can_swap_panes,
    pane_order,
    app_body_ref,
    left_offset_px,
    on_commit_order: (order) => store.setPaneOrder(order),
  });
  const can_moki_sprint = brand.is_moki
    && sidebar_expanded
    && !assistant_settings
    && !pane_drag
    && !store.settings.is_open
    && !search_dialog_open
    && !store.directory_picker
    && !store.workspace_editor;
  const can_moki_wander = can_moki_sprint && !main_pane_hidden;

  useEffect(() => {
    if (assistant_mode || assistant_settings || schedules_open || plugins_open) return;
    function handleLayoutShortcut(event: KeyboardEvent) {
      if (store.settings.is_open || search_dialog_open || store.directory_picker || store.workspace_editor) return;
      if (!(event.metaKey || event.ctrlKey) || event.code !== "Backslash") return;
      if (event.shiftKey && !event.altKey) {
        event.preventDefault();
        store.toggleMainPaneHidden();
      } else if (event.altKey && !event.shiftKey && can_swap_panes) {
        event.preventDefault();
        store.swapPaneOrder();
      }
    }
    window.addEventListener("keydown", handleLayoutShortcut);
    return () => window.removeEventListener("keydown", handleLayoutShortcut);
  }, [assistant_mode, assistant_settings, schedules_open, plugins_open, search_dialog_open, can_swap_panes, store]);

  const workbench_pane_side: "left" | "right" | "full" = main_pane_hidden
    ? "full"
    : pane_order === "workbench-first"
      ? "left"
      : "right";
  const browser_layout_revision = `${pane_order}:${main_pane_hidden}:${sidebar_expanded}:${navigation.effective_left_sidebar_width}:${navigation.effective_right_sidebar_width}:${pane_drag !== null}`;
  const assistant_debug = store.assistants.debug_open && store.assistants.debug_switch.enabled;
  function assistantMiddle() {
    if (group_selected) return <GroupView />;
    return assistant_debug ? <AssistantDebugView /> : <AssistantView />;
  }

  const activity_navigation_revision = store.activity_inbox.navigation_revision;
  useEffect(() => {
    store.activity_inbox.setSchedulesOpen(schedules_open);
  }, [store, schedules_open]);
  useEffect(() => {
    store.activity_inbox.setPluginsOpen(plugins_open);
  }, [store, plugins_open]);
  useEffect(() => {
    if (activity_navigation_revision > 0) {
      setSchedulesOpen(false);
      setPluginsOpen(false);
      setSearchDialogOpen(false);
    }
  }, [activity_navigation_revision]);

  const shell = (
    <main
      className={styles.app_shell}
      data-left-sidebar={sidebar_expanded}
      data-right-sidebar={right_slot_open}
      data-pane-order={pane_order}
      data-main-pane-hidden={main_pane_hidden}
      data-platform={desktop_platform}
      style={{
        "--ez-left-sidebar-width": `${navigation.left_sidebar_width}px`,
        "--ez-right-sidebar-width": `${navigation.effective_right_sidebar_width}px`,
        "--ez-pane-region-left": `${left_offset_px}px`,
      } as CSSProperties}
    >
      <div className={styles.app_body} ref={app_body_ref}>
        {assistant_settings ? <AssistantSettingsPage
          key={assistant_settings.kind === "edit" ? `edit:${assistant_settings.id}` : `create:${assistant_settings.agent?.name ?? ""}`}
          target={assistant_settings}
          sidebar_open={sidebar_expanded}
          resize_handle={sidebar_expanded && <SidebarResizeHandle side="left" />}
        /> : <SessionSidebar
          hidden={!sidebar_expanded}
          on_search={() => { setSchedulesOpen(false); setPluginsOpen(false); setSearchDialogOpen(true); }}
          on_toggle={() => store.toggleLeftSidebar()}
          schedules_open={schedules_open}
          on_schedules={() => { setPluginsOpen(false); setSchedulesOpen(true); }}
          plugins_open={plugins_open}
          on_plugins={() => {
            setSchedulesOpen(false);
            if (plugins_open) setPluginsResetRevision((value) => value + 1);
            else setPluginsOpen(true);
          }}
          on_conversation={() => { setSchedulesOpen(false); setPluginsOpen(false); }}
        />}
        {!assistant_settings && sidebar_expanded && <SidebarResizeHandle side="left" />}
        {!assistant_settings && (schedules_open ? <SchedulesPage sidebar_open={sidebar_expanded}
          on_toggle_sidebar={() => store.toggleLeftSidebar()} on_close={() => setSchedulesOpen(false)} /> :
          plugins_open ? <PluginSettingsPage
            mode="workspace"
            onDirtyChange={() => undefined}
            on_close={() => setPluginsOpen(false)}
            on_toggle_sidebar={() => store.toggleLeftSidebar()}
            reset_revision={plugins_reset_revision}
            sidebar_open={sidebar_expanded}
          /> :
          assistant_mode ? assistantMiddle() : <section
            aria-hidden={main_pane_hidden || undefined}
            className={styles.conversation_area}
            data-conversation-area
            data-main-pane-hidden={main_pane_hidden}
            data-new-session={store.navigation.selected_draft_key !== null}
            inert={main_pane_hidden}
          >
          <div className={styles.conversation_headers} data-tauri-drag-region="deep">
            <SessionHeader
              can_hide_main_pane={!right_slot_hidden}
              can_swap_pane={can_swap_panes}
              on_search={() => setSearchDialogOpen(true)}
              on_start_pane_drag={(event) => startPaneDrag("chat", event)}
              on_toggle_sidebar={() => store.toggleLeftSidebar()}
              pane_order={pane_order}
              session={session}
              show_sidebar_navigation={!sidebar_expanded && chat_is_leftmost}
              sidebar_open={sidebar_expanded}
            />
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
        {right_slot_open && !main_pane_hidden && (
          <SidebarResizeHandle
            label={assistant_mode ? "助理信息栏" : undefined}
            on_collapse_main_pane={!assistant_mode && !right_slot_hidden ? () => store.setMainPaneHidden(true) : undefined}
            side="right"
            swapped={pane_order === "workbench-first"}
          />
        )}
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
        {<ResourceWorkspace
          can_swap_pane={can_swap_panes}
          key={store.reading_device ?? "local"}
          layout_revision={browser_layout_revision}
          main_pane_hidden={main_pane_hidden}
          mode={resource_workspace_mode}
          on_close_overlay={() => store.closeRightSidebarOverlay()}
          on_search_sessions={() => { setSchedulesOpen(false); setPluginsOpen(false); setSearchDialogOpen(true); }}
          on_start_pane_drag={(event) => startPaneDrag("workbench", event)}
          on_swap_pane={() => store.swapPaneOrder()}
          on_toggle_left_sidebar={() => store.toggleLeftSidebar()}
          on_toggle_main_pane={() => store.toggleMainPaneHidden()}
          overlay_root_ref={overlay_root_ref}
          pane_dragging={pane_drag !== null}
          pane_side={workbench_pane_side}
          show_sidebar_navigation={!sidebar_expanded && workbench_is_leftmost}
        />}
        {pane_drag && (
          <div aria-hidden="true" className={styles.pane_drag_overlay} data-pane-drag-overlay>
            <div
              className={styles.pane_drop_zone}
              data-active={pane_drag.target_side === "left"}
              data-side="left"
              data-swap={pane_drag.target_side === "left" && pane_drag.will_swap}
            >
              {pane_drag.target_side === "left" && (
                <span className={styles.pane_drop_hint}>
                  {pane_drag.will_swap
                    ? `松手将「${pane_drag.source === "workbench" ? "工作台" : "主对话"}」移至左侧`
                    : "保持当前位置"}
                </span>
              )}
            </div>
            <div
              className={styles.pane_drop_zone}
              data-active={pane_drag.target_side === "right"}
              data-side="right"
              data-swap={pane_drag.target_side === "right" && pane_drag.will_swap}
            >
              {pane_drag.target_side === "right" && (
                <span className={styles.pane_drop_hint}>
                  {pane_drag.will_swap
                    ? `松手将「${pane_drag.source === "workbench" ? "工作台" : "主对话"}」移至右侧`
                    : "保持当前位置"}
                </span>
              )}
            </div>
            <div
              className={styles.pane_drag_ghost}
              style={{ transform: `translate3d(${Math.round(pane_drag.pointer_x + 14)}px, ${Math.round(pane_drag.pointer_y + 14)}px, 0)` }}
            >
              <Icon name="grip-vertical" size={14} />
              <span>{pane_drag.source === "workbench" ? "资源工作台" : "主对话区"}</span>
            </div>
          </div>
        )}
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
  );

  return brand.is_moki ? (
    <MokiWanderProvider
      canSprint={can_moki_sprint}
      canWander={can_moki_wander}
      onRecallSprint={() => store.activity_inbox.recallSprint()}
      sprintAlert={store.activity_inbox.should_sprint}
    >
      {shell}
    </MokiWanderProvider>
  ) : shell;
});

const MAIN_PANE_COLLAPSE_THRESHOLD_PX = 240;

const SidebarResizeHandle = observer(function SidebarResizeHandle(props: Readonly<{
  side: "left" | "right";
  label?: string;
  swapped?: boolean;
  on_collapse_main_pane?: () => void;
}>) {
  const store = useRootStore();
  const navigation = store.navigation;
  const handle_ref = useRef<HTMLDivElement>(null);
  const drag_ref = useRef<Readonly<{
    pointer_id: number;
    start_x: number;
    start_width: number;
  }> | null>(null);
  const collapse_armed_ref = useRef(false);
  const [dragging, setDragging] = useState(false);
  const [collapse_armed, setCollapseArmed] = useState(false);
  const [announcement, setAnnouncement] = useState("");
  const width = props.side === "left" ? navigation.effective_left_sidebar_width : navigation.effective_right_sidebar_width;
  const minimum = props.side === "left" ? LEFT_SIDEBAR_MIN_WIDTH : RIGHT_SIDEBAR_MIN_WIDTH;
  const maximum = props.side === "left"
    ? navigation.left_sidebar_current_max_width
    : navigation.right_sidebar_current_max_width;
  const label = props.label ?? (props.side === "left" ? "会话栏" : "资源栏");
  // 左栏或已互换至左侧的工作台向右拖加宽 (+1)；默认位于右侧的工作台向左拖加宽 (-1)。
  const direction = props.side === "left" || props.swapped ? 1 : -1;

  function announce(next_width: number) {
    setAnnouncement(`${label}宽度 ${Math.round(next_width)} 像素`);
  }

  function finishDrag() {
    const drag = drag_ref.current;
    if (!drag) return;
    const should_collapse = collapse_armed_ref.current;
    drag_ref.current = null;
    collapse_armed_ref.current = false;
    setDragging(false);
    setCollapseArmed(false);
    delete document.documentElement.dataset.sidebarResizing;
    const handle = handle_ref.current;
    if (handle?.hasPointerCapture?.(drag.pointer_id)) {
      handle.releasePointerCapture?.(drag.pointer_id);
    }
    if (should_collapse && props.on_collapse_main_pane) {
      // 隐藏主对话前把分割宽度复原到拖动前，便于稍后点「显示主对话」恢复原有比例。
      store.setSidebarWidth("right", drag.start_width, false);
      props.on_collapse_main_pane();
      setAnnouncement("已暂时隐藏主对话区");
      return;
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
    collapse_armed_ref.current = false;
    delete document.documentElement.dataset.sidebarResizing;
    const handle = handle_ref.current;
    if (handle?.hasPointerCapture?.(drag.pointer_id)) handle.releasePointerCapture?.(drag.pointer_id);
  }, []);

  function updateFromPointer(client_x: number) {
    const drag = drag_ref.current;
    if (!drag) return;
    const delta = client_x - drag.start_x;
    const raw_width = drag.start_width + direction * delta;
    if (props.side === "right" && props.on_collapse_main_pane) {
      const left_width = navigation.effective_left_sidebar_open ? navigation.effective_left_sidebar_width : 0;
      const available = navigation.viewport_width - left_width;
      const implied_chat_width = available - raw_width;
      const armed = available >= CONVERSATION_MIN_WIDTH + RIGHT_SIDEBAR_MIN_WIDTH
        && implied_chat_width < MAIN_PANE_COLLAPSE_THRESHOLD_PX;
      if (armed !== collapse_armed_ref.current) {
        collapse_armed_ref.current = armed;
        setCollapseArmed(armed);
      }
    }
    store.setSidebarWidth(props.side, raw_width);
  }

  function updateFromKeyboard(event: React.KeyboardEvent<HTMLDivElement>) {
    const step = event.shiftKey ? 24 : 8;
    let next_width: number | null = null;
    if (event.key === "Home") next_width = minimum;
    if (event.key === "End") next_width = maximum;
    if (event.key === "ArrowLeft") next_width = width - direction * step;
    if (event.key === "ArrowRight") next_width = width + direction * step;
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
        data-collapse-armed={collapse_armed || undefined}
        data-dragging={dragging}
        data-side={props.side}
        data-swapped={props.swapped || undefined}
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
          collapse_armed_ref.current = false;
          setCollapseArmed(false);
          drag_ref.current = { pointer_id: event.pointerId, start_x: event.clientX, start_width: width };
          event.currentTarget.setPointerCapture?.(event.pointerId);
          document.documentElement.dataset.sidebarResizing = props.side;
          setDragging(true);
        }}
        onPointerMove={(event) => updateFromPointer(event.clientX)}
        onPointerUp={finishDrag}
        ref={handle_ref}
        role="separator"
        tabIndex={0}
      >
        {collapse_armed && (
          <span aria-hidden="true" className={styles.collapse_snap_hint}>松手隐藏主对话</span>
        )}
      </div>
      <span aria-live="polite" className={styles.sr_only} role="status">{announcement}</span>
    </>
  );
});
