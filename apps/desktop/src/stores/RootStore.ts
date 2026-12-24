import { SidebarOrderStore } from "./SidebarOrderStore";
import { PluginOperationsStore } from "./PluginOperationsStore";
import { childKey } from "./liveExecutionProjection";
import { DesktopPinsStore, pinReference, type DesktopPins, type DesktopPin } from "./DesktopPinsStore";
import { AssistantStore, chatExcerpt } from "../features/assistants/AssistantStore";
import { parseDesktopWorkspace, type DesktopWorkspaceSnapshot } from "../features/resource-workspace/desktopWorkspaceSnapshot";
import { ClientResources } from "../runtime-client/ClientResources";
import type { ResourceWorkspaceSnapshot } from "../features/resource-workspace/resourceWorkspaceSnapshot";
import type { SideChatController } from "../features/resource-workspace/SideChatController";
import { action, makeObservable, observable, reaction, runInAction, type IReactionDisposer } from "mobx";
import type {
  AgentShellSettings,
  AgentVariant,
  AttachmentId,
  ApprovalDecision,
  ApprovalId,
  ApprovalMode,
  ChildTaskId,
  ClearSessionResult,
  CompactSessionOutcome,
  ConversationOwner,
  ConversationHistoryHit,
  GoalId,
  InputDelivery,
  InputId,
  ListMcpServerOptionsRequest,
  SkillManagementSnapshot,
  McpServerKey,
  McpServerOptionSnapshot,
  MessageId,
  MessageFeedback,
  ModelSelection,
  QuotedTextSnapshot,
  PrepareDeleteSessionResult,
  RecallNavigationTarget,
  ReenterFromUserMessageResult,
  RunId,
  RuntimeEvent,
  SessionMaterializationManifest,
  SessionMaterializationResult,
  SessionId,
  SessionResourceLocator,
  SessionCommand,
  ToolCallId,
  ToolDetailSnapshot,
  SystemContextSnapshot,
  SubmitInputMode,
  WorkspaceId,
  WorkspaceSummary,
} from "@ez-assistant/protocol";
import { viewingSnapshot, loadDesktopPreferences, saveDesktopPreferences } from "../native-bridge/desktopPreferences";
import {
  copySessionResourcePath as copyNativeSessionResourcePath,
  NativeResourceFailure,
  openSessionResourceInSystem as openNativeSessionResourceInSystem,
} from "../native-bridge/nativeResource";
import { RuntimeClientError, type RuntimeClient } from "../runtime-client/RuntimeClient";
import type { RuntimeBootstrap } from "../native-bridge/runtimeBootstrap";
import { NetworkDevicesStore } from "./NetworkDevicesStore";
import { APP_SEND_COOLDOWN_MS, APP_SEND_DUPLICATE_WINDOW_MS, type AppSendMessageResult } from "../features/mcp-apps/appLinks";
import { ConnectionStore } from "./ConnectionStore";
import { ComposerQuoteStore } from "./ComposerQuoteStore";
import { ConversationNavigationStore } from "./ConversationNavigationStore";
import { ConversationSearchStore } from "./ConversationSearchStore";
import { HistoryEditStore } from "./HistoryEditStore";
import { DesktopLifecycleStore } from "./DesktopLifecycleStore";
import { DeviceGatewayStore } from "./DeviceGatewayStore";
import { LiveExecutionStore } from "./LiveExecutionStore";
import { MemorySettingsStore } from "./MemorySettingsStore";
import { NavigationStore, type ConversationLocation } from "./NavigationStore";
import {
  isDraftCustomized,
  draftKeyForWorkspace,
  NewSessionDraftStore,
  type NewSessionDraft,
  type NewSessionDraftKey,
} from "./NewSessionDraftStore";
import { RuntimeLifecycleCoordinator, type RuntimeReadQuery } from "./RuntimeLifecycleCoordinator";
import { RuntimeProjectionStore, SIDEBAR_PAGE_SIZE, sessionGroupKey } from "./RuntimeProjectionStore";
import { RunInteractionController } from "./RunInteractionController";
import { SessionManagementController } from "./SessionManagementController";
import { SettingsStore } from "./SettingsStore";
import { TransientFocusStore } from "./TransientFocusStore";
import { ResourceWorkspaceStore } from "../features/resource-workspace/ResourceWorkspaceStore";

import { FeedbackCenterStore } from "../features/feedback-center/FeedbackCenterStore";
import { FeedbackStore } from "../features/feedback/FeedbackStore";
import { ActivityInboxStore, NotificationStore, PendingNotificationStore, resolveNotificationContent, type NotificationTarget } from "../features/notifications";

type BackgroundRunEvent = Extract<RuntimeEvent, { type: "background_run_changed" | "background_run_ended" }>;

export class RootStore {
  readonly #runtime_event_listeners = new Set<(client: RuntimeClient, event: RuntimeEvent) => void>();
  readonly notifications = new NotificationStore({
    scope: () => this.notificationScope(),
    navigate: (target) => this.openNotificationTarget(target),
    acceptsScope: (scope) => this.notificationDevice(scope) !== undefined,
    resolveContent: (notification) => resolveNotificationContent(this.notificationClient(notification.target.scope), notification),
  });
  readonly feedback_center = new FeedbackCenterStore({ client: () => this.#local_runtime.client, scope: () => this.notificationScopeFor(this.#local_runtime.client) });
  readonly feedback = new FeedbackStore({ client: () => this.#runtime.client, scope: () => this.notificationScope() });
  readonly pending_notifications = new PendingNotificationStore({
    client: () => this.#runtime.client,
    selectedSession: () => this.navigation.selected_session_id,
    title: (id) => this.projection.sessionSummary(id)?.title,
    feedback: this.feedback,
  });
  readonly activity_inbox = new ActivityInboxStore({
    isViewing: (destination) => {
      if (typeof document !== "undefined" && (document.visibilityState !== "visible" || !document.hasFocus())) {
        return false;
      }
      if (this.settings.is_open || this.assistants.settings || this.activity_inbox.schedules_open || this.activity_inbox.plugins_open) {
        return false;
      }
      if (destination.type === "collaboration_session") {
        if (this.assistants.mode !== "collaboration") return false;
        const device = this.notificationDevice(destination.scope);
        if (device === undefined) return false;
        return (this.navigation.target_device ?? null) === (device ?? null)
          && this.navigation.selected_session_id === destination.target.owner.session_id;
      }
      if (this.assistants.mode !== "assistant") return false;
      if (destination.type === "assistant") {
        return !this.assistants.selected_group && this.assistants.selected === destination.assistant_id;
      }
      return this.assistants.selected_group === destination.group_id;
    },
    sessionSummary: (scope, session_id) => {
      const device = this.notificationDevice(scope);
      if (device === undefined) return undefined;
      const projection = device ? this.network.contexts.get(device)?.projection : this.local_projection;
      return projection?.sessionSummary(session_id);
    },
    isHiddenSession: (session_id) => session_id.startsWith("scheduled_session_") || this.isEphemeralSideChat(session_id),
    assistantName: (assistant_id) => this.assistants.items.find((item) => item.assistant_id === assistant_id)?.name,
    assistantMuted: (assistant_id) => this.assistants.items.find((item) => item.assistant_id === assistant_id)?.notifications_muted === true,
    groupName: (group_id) => this.assistants.groups.find(group_id)?.name,
  });
  readonly local_connection = new ConnectionStore();
  readonly local_composer_quotes = new ComposerQuoteStore();
  readonly history_edit = new HistoryEditStore(this);
  readonly transient_focus = new TransientFocusStore();
  readonly local_projection = new RuntimeProjectionStore();
  readonly local_live_execution = new LiveExecutionStore();
  readonly navigation = new NavigationStore();
  readonly assistants = new AssistantStore(this.navigation, () => this.#schedulePreferencesSave());
  readonly local_resource_workspace = new ResourceWorkspaceStore(
    () => this.#local_runtime.client,
    (id) => this.network.devices.some((device) => device.id === id && device.desktop_control),
    (side_chat) => {
      if (side_chat.ephemeral && side_chat.session_id) {
        void this.releaseEphemeralSideChat(side_chat.session_id);
      }
    },
  );
  readonly ephemeral_side_chat_ids = observable.set<SessionId>(readStoredEphemeralSideChats());
  readonly #releasing_side_chats = new Set<SessionId>();
  readonly #side_chat_init_promises = new Map<string, Promise<SessionId | null>>();
  readonly local_files: ClientResources;
  readonly network: NetworkDevicesStore;
  directory_picker: Readonly<{ files: ClientResources; initial_path: string | null; resolve: (path: string | null) => void }> | null = null;
  readonly local_new_session_drafts = new NewSessionDraftStore();
  readonly conversation_search = new ConversationSearchStore();
  readonly settings: SettingsStore;
  readonly memory_settings: MemorySettingsStore;
  readonly device_gateway: DeviceGatewayStore;
  readonly desktop_lifecycle: DesktopLifecycleStore;
  pending_session_action = false;
  pending_workspace_action = false;
  workspace_editor: Readonly<
    | { device: string | null; mode: "create"; primary_directory: string | null }
    | { device: string | null; mode: "edit"; workspace_id: WorkspaceId }
  > | null = null;
  composer_pending = false;
  readonly #app_send_in_flight = new Set<string>();
  readonly #app_send_recent = new Map<string, { at: number; text: string }>();
  app_composer_handler: { resources: ResourceWorkspaceStore; scope: string; request: (text: string, active: () => boolean, signal: AbortSignal) => Promise<void> } | null = null;
  async requestAppComposerDraft(resources: ResourceWorkspaceStore, scope: string, text: string, active: () => boolean, signal: AbortSignal): Promise<void> {
    const current = () => active() && !this.composer_pending && !this.reading_projection.is_stale && this.reading_resources === resources && this.reading_scope === scope;
    const handler = this.app_composer_handler;
    if (!current() || !handler || handler.resources !== resources || handler.scope !== scope) throw new Error("请先回到来源会话的输入框");
    await handler.request(text,current,signal);
  }
  async requestAppSendMessage(
    resources: ResourceWorkspaceStore,
    scope: string,
    text: string,
    active: () => boolean,
    signal: AbortSignal,
  ): Promise<AppSendMessageResult> {
    const trimmed = text.trim();
    if (!trimmed) throw new Error("消息内容不能为空");
    const current = () =>
      active()
      && !signal.aborted
      && !this.reading_projection.is_stale
      && this.reading_resources === resources
      && this.reading_scope === scope
      && this.reading_connection.state === "connected";
    if (!current()) throw new Error("请先回到来源会话并保持连接可用后再发送");
    if (this.#app_send_in_flight.has(scope) || this.composer_pending) {
      return { sent: false, debounced: true, reason: "in_flight" };
    }
    const now = Date.now();
    const recent = this.#app_send_recent.get(scope);
    if (recent && now - recent.at < APP_SEND_COOLDOWN_MS) {
      return { sent: false, debounced: true, reason: "cooldown" };
    }
    if (recent && recent.text === trimmed && now - recent.at < APP_SEND_DUPLICATE_WINDOW_MS) {
      return { sent: false, debounced: true, reason: "duplicate" };
    }
    this.#app_send_in_flight.add(scope);
    this.#app_send_recent.set(scope, { at: now, text: trimmed });
    try {
      if (scope.startsWith("session:")) {
        const session_id = scope.slice(8);
        const summary = this.reading_projection.sessionSummary(session_id);
        const variant = summary?.current_variant ?? "build";
        const queued = Boolean(summary?.active_run_id);
        const ok = await this.submitInput(session_id, trimmed, variant);
        if (!ok) {
          this.#app_send_recent.delete(scope);
          throw new Error(this.interaction_error ?? "消息发送失败，请重试");
        }
        return { sent: true, queued };
      }
      if (scope.startsWith("draft:")) {
        const draft_key = this.navigation.selected_draft_key;
        if (!draft_key || scope !== `draft:${draft_key}`) {
          throw new Error("请先回到来源会话草稿后再发送");
        }
        const ok = await this.materializeNewSessionDraft(draft_key, trimmed);
        if (!ok) {
          this.#app_send_recent.delete(scope);
          throw new Error(this.interaction_error ?? "新会话发送失败，请重试");
        }
        return { sent: true, queued: false };
      }
      throw new Error("当前页面未绑定到可发送的会话");
    } catch (error) {
      this.#app_send_recent.delete(scope);
      throw error;
    } finally {
      this.#app_send_in_flight.delete(scope);
    }
  }

  interaction_error: string | null = null;
  pending_queue_input_id: InputId | null = null;
  pending_approval_id: ApprovalId | null = null;
  pending_compaction_session_id: SessionId | null = null;
  pending_compaction_cancel_session_id: SessionId | null = null;
  session_notice: Readonly<{
    session_id: SessionId;
    tone: "success" | "warning" | "neutral";
    message: string;
    action?: "retry_title";
  }> | null = null;

  readonly conversation_navigation: ConversationNavigationStore;
  readonly #local_runtime: RuntimeLifecycleCoordinator;
  readonly #run_interaction: RunInteractionController;
  readonly #session_management: SessionManagementController;
  #disposed = false;
  readonly #draft_skill_requests = new Map<NewSessionDraftKey, object>();
  readonly #draft_mcp_requests = new Map<NewSessionDraftKey, object>();
  #preferences_save_timer: number | null = null;
  #preferences_initialization: Promise<void> | null = null;
  #initial_connection: Promise<void> | null = null;
  #bootstrap_mode: RuntimeBootstrap['capabilities']['mode'] | undefined;
  #pending_snapshot: ResourceWorkspaceSnapshot | null = null;
  readonly sidebar_order = new SidebarOrderStore(this, (target) => target ? this.network.context(target).runtime : this.#local_runtime);
  readonly plugin_operations = new PluginOperationsStore();
  readonly pins = new DesktopPinsStore((pins) => this.flushPreferences(pins));
  #workspace_snapshot: DesktopWorkspaceSnapshot | null = null;
  #preferences_read_failed = false;
  #preferences_ready = false;
  #preferences_pending: Promise<void> = Promise.resolve();
  #last_saved_preferences = "";
  #resource_snapshot_disposer: IReactionDisposer;
  #resource_restore: Promise<void> | null = null;
  readonly #save_view_state = () => this.#schedulePreferencesSave();
  readonly #flush_view_state = () => { void this.flushPreferences().catch(() => undefined); };
  #conversation_search_revision = 0;
  #conversation_location_read: AbortController | null = null;
  #previous_page_reads = new WeakMap<object, Promise<boolean>>();
  #title_notice_timer: number | null = null;
  #runtime_state_disposer: IReactionDisposer;
  #resource_scope_disposer: IReactionDisposer;
  #provider_defaults_disposer: IReactionDisposer;
  #pending_notifications_disposer: IReactionDisposer;
  #feedback_disposer: IReactionDisposer;
  #history_edit_selection_disposer: IReactionDisposer;
  #device_navigation_disposer: IReactionDisposer;
  #activity_inbox_read_disposer: IReactionDisposer;
  #feedback_navigator_disposer: () => void;

  constructor(private readonly target_options: Readonly<{ target_kind?: "local" | "remote"; target_address?: string; restore_resources?: boolean; flush_application_preferences?: () => Promise<void> }> = {}) {
    this.#local_runtime = new RuntimeLifecycleCoordinator({
      on_event: (event) => {
        this.notifications.ingest(event, this.notificationScopeFor(this.#local_runtime.client));
        this.activity_inbox.ingestEvent(this.notificationScopeFor(this.#local_runtime.client), event, this.#local_runtime.client, true);
        const source = this.#local_runtime.client;
        const scope = this.notificationScopeFor(source);
        const change = event.event;
        // 联系人往来只在接待记录中查看，不弹系统通知；显式 silent 消息不弹系统通知。
        if (source && scope && change.type === "assistant_chat_changed" && !change.contact_id && !change.silent) {
          const { assistant_id, sequence } = change;
          void this.notifications.publishScoped(JSON.stringify([scope,"assistant",assistant_id,sequence]), scope, async () => {
            const page = await source.command({type:"get_assistant_chat", payload:{assistant_id, before_sequence:sequence+1, limit:1}});
            const message = page.payload.messages[0];
            if (!message || message.sender !== "assistant" || message.sequence !== sequence) return null;
            // 发往外部渠道的消息在内置 IM 只是静默留档，主人已在该渠道收到，不再弹系统通知。
            if (message.channel) return null;
            const list = await source.command({type:"list_assistants", payload:{}});
            const item = list.payload.assistants.find(i => i.assistant_id === assistant_id);
            // 消息免打扰：只抑制系统通知，列表与私聊照常更新。
            if (!item || item.notifications_muted) return null;
            return {title:item.name, body:(chatExcerpt(message) || "新消息").slice(0,180)};
          }, async () => {
            await this.notifications.platform.focus();
            if (scope !== this.notificationScopeFor(this.local_runtime_client)) return;
            await this.assistants.list();
            if (this.assistants.items.some(i => i.assistant_id === assistant_id)) this.assistants.select(assistant_id);
          });
        }
        // Agent 主动发出 important 级别通知时，同步推送系统通知，点击直达对应助理或协作会话。
        if (
          source &&
          scope &&
          change.type === "agent_notification" &&
          change.action === "notify" &&
          change.level === "important"
        ) {
          const notice = change;
          const key = JSON.stringify([scope, "agent_notice", notice.dedup_key, event.sequence]);
          void this.notifications.publishScoped(key, scope, async () => {
            const fallback_title =
              notice.mode === "assistant" && notice.assistant_id
                ? (this.assistants.items.find((i) => i.assistant_id === notice.assistant_id)?.name ?? "助理提醒")
                : (notice.session_id ? this.local_projection.sessionSummary(notice.session_id)?.title : undefined) ?? "Moki 提醒";
            return {
              title: notice.title?.trim() || fallback_title,
              body: (notice.summary?.trim() || "有新的重要提醒").slice(0, 180),
            };
          }, async () => {
            await this.notifications.platform.focus();
            if (scope !== this.notificationScopeFor(this.local_runtime_client)) return;
            if (notice.mode === "assistant" && notice.assistant_id) {
              await this.assistants.list();
              if (this.assistants.items.some((i) => i.assistant_id === notice.assistant_id)) {
                this.assistants.select(notice.assistant_id);
              }
            } else if (notice.session_id) {
              await this.openNotificationTarget({
                kind: "turn",
                scope,
                owner: { type: "main_session", session_id: notice.session_id },
                run_id: notice.dedup_key,
              });
            }
          });
        }
        this.history_edit.observe(event, this.#local_runtime.client);
        this.#publishRuntimeEvent(this.#local_runtime.client, event.event);
        if (event.event.type === "ui_app_open_requested") {
          this.handleUiAppOpenRequested(null, event.event);
        }
        if (event.event.type === "ui_app_inspect_requested") {
          void this.handleUiAppInspectRequested(null, event.event);
        }
        if (event.event.type === "ui_app_act_requested") {
          void this.handleUiAppActRequested(null, event.event);
        }
        if (this.navigation.target_device) return;
        this.conversation_navigation.observe(event.event, this.#local_runtime.client);
        this.feedback.setScope(this.notificationScope());
        this.feedback.ingest(event);
        this.pending_notifications.setConnection(this.notificationScope(), this.local_connection.state === "connected" && !this.local_projection.is_stale);
        this.pending_notifications.ingest(event);
      },
      require_selected_target: this.target_options.target_kind !== undefined,
      connection: this.local_connection,
      live_execution: this.local_live_execution,
      navigation: this.navigation,
      projection: this.local_projection,
      report_interaction_error: (message) => {
        this.interaction_error = message;
      },
      refresh_device_gateway: () => this.device_gateway.scheduleRefresh(),
      mark_device_gateway_stale: () => this.device_gateway.markStale(),
      on_title_generation_finished: (session_id, trigger, outcome, error) => {
        if (trigger !== "manual") return;
        if (this.#title_notice_timer !== null) {
          window.clearTimeout(this.#title_notice_timer);
          this.#title_notice_timer = null;
        }
        let notice: typeof this.session_notice = null;
        if (outcome === "succeeded") {
          notice = { session_id, tone: "success", message: "标题已更新。" };
        } else if (outcome === "failed") {
          let message = "标题生成失败。";
          if (error?.code === "timeout") {
            message = "标题生成超时，请重试。";
          } else if (error?.code === "model_execution_failed") {
            message = "标题模型调用失败，请重试。";
          }
          notice = { session_id, tone: "warning", message, action: "retry_title" };
        }
        runInAction(() => {
          this.session_notice = notice;
        });
        if (outcome === "succeeded") {
          this.#title_notice_timer = window.setTimeout(() => {
            this.#title_notice_timer = null;
            runInAction(() => this.clearSessionNotice(session_id));
          }, 1600);
        }
      },
    });
    this.network = new NetworkDevicesStore(() => this.#local_runtime.client, this.navigation,
      (message) => this.showInteractionError(message), () => this.local_files.desktop,
      (device, event) => {
        const source = this.network.contexts.get(device)?.runtime.client ?? null;
        this.notifications.ingest(event, this.notificationScopeFor(source));
        this.activity_inbox.ingestEvent(this.notificationScopeFor(source), event, source, false);
        this.history_edit.observe(event, source);
        this.#publishRuntimeEvent(source, event.event);
        if (event.event.type === "ui_app_open_requested") {
          this.handleUiAppOpenRequested(device, event.event);
        }
        if (event.event.type === "ui_app_inspect_requested") {
          void this.handleUiAppInspectRequested(device, event.event);
        }
        if (event.event.type === "ui_app_act_requested") {
          void this.handleUiAppActRequested(device, event.event);
        }
        if (this.navigation.target_device !== device) return;
        this.conversation_navigation.observe(event.event, this.#runtime.client);
        this.feedback.setScope(this.notificationScope());
        this.feedback.ingest(event);
        this.pending_notifications.setConnection(this.notificationScope(), this.connection.state === "connected" && !this.projection.is_stale);
        this.pending_notifications.ingest(event);
      }, () => this.workspace_editor?.device ?? null, {
        restore: (device, context) => {
          const saved = this.#workspace_snapshot?.devices.find((item) => item.device === device);
          if (!saved) return;
          runInAction(() => { context.sidebar.expanded_workspaces.replace(saved.expanded); });
          if (saved.defaults) {
            context.drafts.applyDefaults(saved.defaults.approval, this.#bootstrap_mode === 'enterprise' ? null : saved.defaults.model);
          }
        },
        retain: () => { this.#workspace_snapshot = this.captureDesktopWorkspace(); },
      });
    const selectedHistory = () => {
      const session_id = this.navigation.selected_session_id;
      return session_id ? this.#conversationHistoryForLocation({ session_id, child_task_id: this.navigation.selected_child_task_id }) : undefined;
    };
    this.conversation_navigation = new ConversationNavigationStore(() => {
      if (this.connection.state !== "connected" || this.projection.is_stale) return null;
      const history = selectedHistory();
      const runtime = this.#runtime;
      const client = runtime.client;
      return history && client ? { owner: history.owner, generation: history.generation, runtime, client } : null;
    }, () => selectedHistory()?.items ?? []);
    this.#device_navigation_disposer = reaction(() => this.navigation.target_device, () => {
      this.conversation_search.reset();
      this.#conversation_search_revision++;
      runInAction(() => { this.interaction_error = null; this.session_notice = null; });
    });
    this.#pending_notifications_disposer = reaction(
      () => ({ state: this.connection.state, scope: this.notificationScope(), stale: this.projection.is_stale }),
      ({ state, scope, stale }) => {
        this.feedback.setScope(scope);
        this.feedback_center.setScope(this.notificationScopeFor(this.#local_runtime.client));
        this.pending_notifications.setConnection(scope, state === "connected" && !stale);
      },
      { fireImmediately: true },
    );
    this.#feedback_disposer = reaction(
      () => {
        const session_id = this.navigation.selected_session_id;
        return { state: this.connection.state, scope: this.notificationScope(), session_id,
          view: session_id ? this.projection.session_views.get(session_id) : undefined };
      },
      ({ state, scope, session_id }) => {
        this.feedback.setScope(scope);
        this.feedback_center.setScope(this.notificationScopeFor(this.#local_runtime.client));
        if (state === "connected" && session_id) void this.feedback.refresh(session_id);
      },
      { fireImmediately: true },
    );
    this.#feedback_navigator_disposer = this.notifications.registerFeedbackNavigator(async (target) => {
      if (!(await this.openNotificationTarget(target))) return;
      await this.feedback.refresh(target.owner.session_id);
      if (this.feedback.errors.has(target.owner.session_id)) throw new Error("问题尚未同步，请重试。");
      if (target.scope !== this.notificationScope() || this.navigation.selected_session_id !== target.owner.session_id) return;
      const request = this.feedback.requests.get(target.request_id);
      if (request?.status === "pending") this.feedback.open(request);
      else this.showInteractionError("这个问题已处理或已失效，当前显示会话最新状态。");
    });
    this.local_files = new ClientResources(() => this.#local_runtime.client, this.target_options.target_kind !== "remote");
    this.device_gateway = new DeviceGatewayStore({
      get_client: () => this.#local_runtime.client,
      refresh_application: () => this.#local_runtime.loadApplication(),
    });
    this.desktop_lifecycle = new DesktopLifecycleStore({
      resources: this.local_resource_workspace,
      is_local_target: () => this.target_options.target_kind !== "remote",
      prepare_runtime_mutation: (kind) => this.#local_runtime.prepareForNativeRuntimeMutation(kind),
      reconnect_runtime: (bootstrap) => this.#local_runtime.reconnectAfterNativeRuntimeMutation(bootstrap),
      mark_runtime_stopped: () => this.local_connection.markRuntimeStopped(),
      save_preferences: () => this.#schedulePreferencesSave(),
      flush_preferences: async () => {
        await this.flushPreferences();
        await this.target_options.flush_application_preferences?.();
      },
    });
    this.#resource_scope_disposer = reaction(
      () => ({ resources: this.reading_resources, scope: this.reading_scope }),
      ({ resources, scope }) => resources.selectScope(scope),
      { fireImmediately: true },
    );
    this.#resource_snapshot_disposer = reaction(
      () => this.captureDesktopWorkspace(),
      () => this.#schedulePreferencesSave(),
    );
    // 原生滚动事件以 capture 接住嵌套查看器；查看状态仍由各页面持有。
    window.addEventListener("scroll", this.#save_view_state, true);
    window.addEventListener("pointerup", this.#save_view_state);
    window.addEventListener("wheel", this.#save_view_state, { capture: true, passive: true });
    window.addEventListener("keyup", this.#save_view_state);
    window.addEventListener("blur", this.#flush_view_state);
    window.addEventListener("pagehide", this.#flush_view_state);
    window.addEventListener("pagehide", this.local_resource_workspace.disconnectTerminals);
    this.desktop_lifecycle.start();
    this.#runtime_state_disposer = reaction(
      () => this.local_connection.state,
      (state) => {
        this.desktop_lifecycle.syncRuntimeState(state);
        if (state === "connected") {
          void this.#restoreResourceSnapshot();
          void this.#cleanupOrphanEphemeralSideChats();
        }
      },
      { fireImmediately: true },
    );
    this.settings = new SettingsStore({
      get_client: () => this.#local_runtime.client,
      get_permission_context: () => {
        const session_id = this.navigation.target_device ? null : this.navigation.selected_session_id;
        const session = this.local_projection.sessionSummary(session_id);
        return {
          session_id,
          workspace_id: session?.workspace_id ?? null,
        };
      },
      refresh_application: () => this.#local_runtime.loadApplication(),
    });
    this.#activity_inbox_read_disposer = reaction(
      () => ({
        mode: this.assistants.mode,
        device: this.navigation.target_device,
        session_id: this.navigation.selected_session_id,
        assistant_id: this.assistants.selected,
        group_id: this.assistants.selected_group,
        settings_open: this.settings.is_open,
        assistant_settings: Boolean(this.assistants.settings),
        schedules_open: this.activity_inbox.schedules_open,
        plugins_open: this.activity_inbox.plugins_open,
      }),
      (state) => {
        if (state.settings_open || state.assistant_settings || state.schedules_open || state.plugins_open) return;
        if (state.mode === "collaboration" && state.session_id) {
          const client = state.device ? this.network.contexts.get(state.device)?.runtime.client ?? null : this.#local_runtime.client;
          const scope = this.notificationScopeFor(client);
          if (scope) {
            this.activity_inbox.markDestinationRead({ type: "collaboration_session", scope, session_id: state.session_id });
          }
        } else if (state.mode === "assistant") {
          if (state.group_id) {
            this.activity_inbox.markDestinationRead({ type: "assistant_group", group_id: state.group_id });
          } else if (state.assistant_id) {
            this.activity_inbox.markDestinationRead({ type: "assistant", assistant_id: state.assistant_id });
          }
        }
      },
    );
    this.memory_settings = new MemorySettingsStore({
      get_client: () => this.#local_runtime.client,
    });
    const current_resources = () => this.resource_workspace;
    const current_files = () => this.files;
    this.#history_edit_selection_disposer = reaction(
      () => [this.navigation.target_device, this.navigation.selected_session_id, this.navigation.selected_child_task_id],
      () => this.history_edit.selectionChanged(),
      { equals: (left, right) => left.every((value, index) => value === right[index]) },
    );
    const current_connection = () => this.connection;
    const current_runtime = () => this.#runtime;
    this.#session_management = new SessionManagementController({
      get resources() { return current_resources(); },
      get files() { return current_files(); },
      get connection() { return current_connection(); },
      navigation: this.navigation,
      get runtime() { return current_runtime(); },
      save_preferences: () => this.#schedulePreferencesSave(),
      select_draft: (workspace_id) => this.openNewSessionDraft(workspace_id, this.navigation.target_device),
      select_session: (session_id) => this.selectSession(session_id),
      state: this,
    });
    this.#run_interaction = new RunInteractionController({
      get connection() { return current_connection(); },
      get runtime() { return current_runtime(); },
      state: this,
      input_scope: () => this.history_edit.ordinaryKey,
      supports_intervention: () => !this.projection.is_stale && Boolean(this.projection.application?.capabilities.input_intervention),
      queue_notice: (session_id, message) => { this.session_notice = { session_id, tone: "neutral", message }; },
    });
    this.#provider_defaults_disposer = reaction(
      () => this.local_projection.application?.providers.map((provider) => `${provider.source ?? 'local'}:${provider.provider_instance_id}`).join("\n") ?? null,
      () => this.#discardUnavailableDefaultModel(),
    );
    makeObservable(this, {
      pending_session_action: observable,
      pending_workspace_action: observable,
      workspace_editor: observable,
      directory_picker: observable,
      finishDirectorySelection: action,
      composer_pending: observable,
      interaction_error: observable,
      pending_queue_input_id: observable,
      pending_approval_id: observable,
      pending_compaction_session_id: observable,
      pending_compaction_cancel_session_id: observable,
      session_notice: observable,
      connect: action,
      retryConnection: action,
      initializePreferences: action,
      selectSession: action,
      openChildTask: action,
      closeChildTask: action,
      navigateBack: action,
      navigateForward: action,
      searchConversationHistory: action,
      selectConversationHistoryHit: action,
      openConversationHistoryHit: action,
      openRecallNavigationTarget: action,
      locateTextQuoteSource: action,
      cancelChildTask: action,
      openNewSessionDraft: action,
      switchDraftDevice: action,
      moveNewSessionDraft: action,
      clearNewSessionDraft: action,
      materializeNewSessionDraft: action,
      forkSession: action,
      prepareDeleteSession: action,
      deleteSession: action,
      clearSession: action,
      compactSession: action,
      generateSessionTitle: action,
      cancelSessionCompaction: action,
      clearSessionNotice: action,
      addWorkspace: action,
      openWorkspaceEditor: action,
      closeWorkspaceEditor: action,
      saveWorkspaceEditor: action,
      removeWorkspace: action,
      openWorkspace: action,
      openSessionWorkspaceDirectory: action,
      openSessionResourceInSystem: action,
      copySessionResourcePath: action,
      copyWorkspacePath: action,
      copySessionId: action,
      submitInput: action,
      submitSessionCommand: action,
      exportSession: action,
      setSessionModel: action,
      setNewSessionDraftModel: action,
      setSessionVariant: action,
      setSessionApprovalMode: action,
      setNewSessionDraftApprovalMode: action,
      setSessionReasoningEffort: action,
      renameSession: action,
      setSessionPinned: action,
      setMessageFeedback: action,
      archiveSession: action,
      prioritizeQueuedInput: action,
      interveneQueuedInput: action,
      cancelQueuedInput: action,
      resumeQueuedInput: action,
      resumeAllQueuedInputs: action,
      interruptRun: action,
      clearWorkPlan: action,
      stopGoal: action,
      resumeGoal: action,
      clearGoal: action,
      decideApproval: action,
      rejectApprovalAndStopRun: action,
      restoreSession: action,
      clearInteractionError: action,
      showInteractionError: action,
      loadPreviousConversationPage: action,
      locateConversationRun: action,
      getSystemContext: action,
      toggleWorkspace: action,
      toggleLeftSidebar: action,
      toggleRightSidebar: action,
      openRightSidebar: action,
      closeRightSidebarOverlay: action,
      setPaneOrder: action,
      swapPaneOrder: action,
      setMainPaneHidden: action,
      toggleMainPaneHidden: action,
      setSidebarWidth: action,
      resetSidebarWidth: action,
      resetSidebarLayout: action,
      dispose: action,
    });
  }

  get device_context() { return this.navigation.target_device ? this.network.contexts.get(this.navigation.target_device) : undefined; }
  get connection() { return this.device_context?.connection ?? this.local_connection; }
  get projection() { return this.device_context?.projection ?? this.local_projection; }
  get live_execution() { return this.device_context?.live_execution ?? this.local_live_execution; }
  get composer_quotes() { return this.device_context?.quotes ?? this.local_composer_quotes; }
  get resource_workspace() { return this.device_context?.resources ?? this.local_resource_workspace; }
  deviceLabel(device: string | null): string {
    if (device === null && this.target_options.target_kind === "remote") return this.target_options.target_address?.split("/users/")[0] ?? "当前 Host";
    return this.network.label(device);
  }

  get reading_device() { return this.navigation.target_device; }

  get reading_context() { return this.reading_device ? this.network.contexts.get(this.reading_device) : undefined; }

  get reading_resources() { return this.reading_context?.resources ?? this.local_resource_workspace; }

  get reading_files() { return this.reading_context?.files ?? this.local_files; }

  get reading_projection() { return this.reading_context?.projection ?? this.local_projection; }

  get reading_connection() { return this.reading_context?.connection ?? this.local_connection; }

  get reading_drafts() { return this.reading_context?.drafts ?? this.local_new_session_drafts; }

  get reading_scope() {
    return this.navigation.selected_session_id
      ? `session:${this.navigation.selected_session_id}` : `draft:${this.navigation.selected_draft_key ?? "unbound"}`;
  }

  async connectReadingResources(): Promise<void> {
    const device = this.reading_device;
    const scope = this.reading_scope;
    try {
      if (device) await this.network.ensureConnected(device);
      if (this.#disposed || this.reading_device !== device || this.reading_scope !== scope) return;
      const runtime = device ? this.network.context(device).runtime : this.#local_runtime;
      const client = runtime.client;
      if (client && scope.startsWith("session:")) {
        const result = await client.command({ type: "get_session_view", payload: { session_id: scope.slice(8) } });
        if (this.#disposed || client !== runtime.client || this.reading_device !== device || this.reading_scope !== scope) return;
        if (result.payload.snapshot.value.session.session_id !== scope.slice(8)) throw new Error("资源会话归属不匹配。");
        runInAction(() => this.reading_projection.applySessionSnapshot(result.payload.snapshot));
      }
    } catch (failure) { if (!this.#disposed) this.showInteractionError(displayError(failure)); }
  }

  captureDesktopWorkspace(pins: DesktopPins = this.pins.value): DesktopWorkspaceSnapshot {
    const retained = new Map(this.#workspace_snapshot?.devices.map((item) => [item.device, item]));
    retained.set(null, { device: null, expanded: [...this.navigation.expanded_workspaces], resources: viewingSnapshot(this.local_resource_workspace.captureSnapshot(), this.local_files.desktop, this.local_files.native_host) });
    for (const [device, context] of this.network.contexts) retained.set(device, {
      device, expanded: [...context.sidebar.expanded_workspaces], defaults: { approval: context.drafts.default_approval_mode, model: context.drafts.default_model_selection }, resources: viewingSnapshot(context.resources.captureSnapshot(), this.local_files.desktop, false),
    });
    const named_pins = { ...pins, items: pins.items.map((pin) => {
      const projection = pin.device ? this.network.contexts.get(pin.device)?.projection : this.local_projection;
      const current = projection?.sessionSummary(pin.session_id);
      const device_name = pin.device ? this.network.devices.find((device) => device.id === pin.device)?.name ?? pin.device_name : pin.device_name;
      return { ...pin, title: current?.title ?? pin.title, device_name };
    }) };
    return { version: 1, owner: this.target_options.target_address ?? "local", pins: named_pins, assistant_view: this.assistants.preference,
      devices: [...retained.values()] };
  }

  get new_session_drafts() { return this.device_context?.drafts ?? this.local_new_session_drafts; }
  get files() { return this.device_context?.files ?? this.local_files; }
  get #runtime() { return this.device_context?.runtime ?? this.#local_runtime; }
  get sidebar_context() { return this.network.browsing_device ? this.network.contexts.get(this.network.browsing_device) : undefined; }
  get sidebar_projection() { return this.sidebar_context?.projection ?? this.local_projection; }
  get sidebar_navigation() { return this.sidebar_context?.sidebar ?? this.navigation; }
  get sidebar_connection() { return this.sidebar_context?.connection ?? this.local_connection; }
  get remote_device() { return this.navigation.target_device !== null; }

  get local_runtime_client() { return this.#local_runtime.client; }
  get runtime_client() { return this.#runtime.client; }

  subscribeRuntimeEvents(client: RuntimeClient, listener: (event: RuntimeEvent) => void): () => void {
    const receive = (source: RuntimeClient, event: RuntimeEvent) => { if (source === client) listener(event); };
    this.#runtime_event_listeners.add(receive);
    return () => { this.#runtime_event_listeners.delete(receive); };
  }

  subscribeBackgroundRuns(client: RuntimeClient, session_id: SessionId, listener: (event: BackgroundRunEvent) => void): () => void {
    return this.subscribeRuntimeEvents(client, (event) => {
      if ((event.type === "background_run_changed" || event.type === "background_run_ended") && event.session_id === session_id) listener(event);
    });
  }

  #publishRuntimeEvent(client: RuntimeClient | null, event: RuntimeEvent): void {
    if (client) for (const listener of this.#runtime_event_listeners) listener(client, event);
  }

  handleUiAppOpenRequested(
    device: string | null,
    event: Extract<RuntimeEvent, { type: "ui_app_open_requested" }>,
  ): void {
    const workspace = device ? this.network.contexts.get(device)?.resources : this.local_resource_workspace;
    if (!workspace || workspace.shutting_down) return;
    const scope = `session:${event.session_id}`;
    const group = workspace.ensureGroup(scope);
    if (group.closing) return;
    let app;
    try {
      app = workspace.openApp(event.target, event.arguments, event.instance_key ?? undefined, group);
    } catch (error: unknown) {
      this.showInteractionError(displayError(error));
      return;
    }
    const was_loaded = Boolean(app.source);
    if (
      this.reading_resources === workspace
      && workspace.active_group === group
      && this.assistants.mode !== "assistant"
    ) {
      runInAction(() => {
        this.openRightSidebar();
      });
    }
    if (was_loaded) {
      void app.locate(event.arguments)
        .then(async () => {
          const endpoint = await app.endpoint();
          await endpoint.notifyOpened(event.arguments);
        })
        .catch(() => undefined);
    }
  }

  async #ensureWorkbenchTabVisible(
    device: string | null,
    workspace: ResourceWorkspaceStore,
    session_id: SessionId,
    tab_id: string,
  ): Promise<void> {
    if (this.navigation.target_device !== device) return;
    if (this.navigation.selected_session_id !== session_id) return;
    const was_open = this.navigation.right_sidebar_open;
    const was_active = workspace.active_tab_key === tab_id;
    if (!was_open) this.openRightSidebar();
    if (!was_active) workspace.focusAppTab(session_id, tab_id);
    if (!was_open || !was_active) {
      await new Promise<void>((resolve) => {
        let settled = false;
        const done = () => {
          if (settled) return;
          settled = true;
          clearTimeout(fallbackTimer);
          resolve();
        };
        // 窗口退到后台或被遮挡时 WKWebView 会暂停 rAF，必须设置短超时兜底避免卡死。
        const fallbackTimer = setTimeout(done, 80);
        if (typeof requestAnimationFrame === "function") {
          requestAnimationFrame(() => requestAnimationFrame(done));
        }
      });
    }
  }

  async handleUiAppInspectRequested(
    device: string | null,
    event: Extract<RuntimeEvent, { type: "ui_app_inspect_requested" }>,
  ): Promise<void> {
    const context = device ? this.network.contexts.get(device) : null;
    const workspace = device ? context?.resources : this.local_resource_workspace;
    const client = device ? context?.runtime.client : this.#local_runtime.client;
    if (!client) return;
    if (!workspace || workspace.shutting_down) {
      await client
        .command({
          type: "respond_ui_app_inspect",
          payload: { request_id: event.request_id, status: "unavailable", error: "工作台不可用" },
        })
        .catch(() => undefined);
      return;
    }
    const controller = workspace.findAppController(event.session_id, event.tab_id);
    if (!controller) {
      await client
        .command({
          type: "respond_ui_app_inspect",
          payload: { request_id: event.request_id, status: "unavailable", error: "未找到对应工作台标签页" },
        })
        .catch(() => undefined);
      return;
    }
    if (event.focus_tab || event.include_screenshot) {
      await this.#ensureWorkbenchTabVisible(device, workspace, event.session_id, event.tab_id);
    }
    const outcome = await controller.inspectDom({
      include_screenshot: Boolean(event.include_screenshot),
    });
    await client
      .command({
        type: "respond_ui_app_inspect",
        payload: {
          request_id: event.request_id,
          status: outcome.status,
          ...(outcome.snapshot ? { snapshot: outcome.snapshot } : {}),
          ...(outcome.screenshot_media_type ? { screenshot_media_type: outcome.screenshot_media_type } : {}),
          ...(outcome.screenshot_base64 ? { screenshot_base64: outcome.screenshot_base64 } : {}),
          ...(outcome.error ? { error: outcome.error } : {}),
        },
      })
      .catch((error) => {
        console.warn("[moki-workbench] respond_ui_app_inspect failed:", error);
      });
  }

  async handleUiAppActRequested(
    device: string | null,
    event: Extract<RuntimeEvent, { type: "ui_app_act_requested" }>,
  ): Promise<void> {
    const context = device ? this.network.contexts.get(device) : null;
    const workspace = device ? context?.resources : this.local_resource_workspace;
    const client = device ? context?.runtime.client : this.#local_runtime.client;
    if (!client) return;
    if (!workspace || workspace.shutting_down) {
      await client
        .command({
          type: "respond_ui_app_act",
          payload: { request_id: event.request_id, status: "unavailable", error: "工作台不可用" },
        })
        .catch(() => undefined);
      return;
    }
    const controller = workspace.findAppController(event.session_id, event.tab_id);
    if (!controller) {
      await client
        .command({
          type: "respond_ui_app_act",
          payload: { request_id: event.request_id, status: "unavailable", error: "未找到对应工作台标签页" },
        })
        .catch(() => undefined);
      return;
    }
    if (event.focus_tab !== false) {
      await this.#ensureWorkbenchTabVisible(device, workspace, event.session_id, event.tab_id);
    }
    const outcome = await controller.act(event.action, event.expected_generation);
    await client
      .command({
        type: "respond_ui_app_act",
        payload: {
          request_id: event.request_id,
          status: outcome.status,
          ...(outcome.step_results ? { step_results: outcome.step_results } : {}),
          ...(outcome.action_result ? { action_result: outcome.action_result } : {}),
          ...(outcome.snapshot ? { snapshot: outcome.snapshot } : {}),
          ...(outcome.error ? { error: outcome.error } : {}),
        },
      })
      .catch((error) => {
        console.warn("[moki-workbench] respond_ui_app_act failed:", error);
      });
  }

  get intervention() { return this.#run_interaction.intervention; }

  connect(bootstrap?: RuntimeBootstrap): Promise<void> {
    this.#initial_connection ??= this.#connectAndRestore(bootstrap);
    return this.#initial_connection;
  }

  async #connectAndRestore(bootstrap?: RuntimeBootstrap): Promise<void> {
    this.#disposed = false;
    this.#bootstrap_mode = bootstrap?.capabilities.mode;
    await this.initializePreferences();
    if (this.#disposed) return;
    // 企业新草稿始终从组织默认起步。旧版桌面偏好里的选择不属于该草稿。
    if (this.#bootstrap_mode === 'enterprise') {
      runInAction(() => this.new_session_drafts.applyDefaults(this.new_session_drafts.default_approval_mode, null));
    }
    if (!this.navigation.selected_session_id && !this.navigation.selected_draft_key) {
      this.new_session_drafts.open("unbound");
      this.navigation.selectDraft("unbound");
    }
    await this.#local_runtime.connect(bootstrap);
    if (bootstrap?.session?.identity && this.target_options.target_kind !== "remote") {
      if (!this.#disposed) void this.network.refresh();
    }
    if (this.#disposed || this.connection.state !== "connected") return;
    const draft_key = this.navigation.selected_draft_key;
    if (draft_key) void this.#loadNewSessionDraftSkills(draft_key);
    await this.#restoreResourceSnapshot();
    this.local_resource_workspace.syncAllSessionUiApps();
    await this.retryPinImport();
  }

  retryLocalConnection(): void { this.#local_runtime.retryConnection(); }

  retryConnection(): void {
    this.#runtime.retryConnection();
  }

  initializePreferences(): Promise<void> {
    this.#preferences_initialization ??= this.#loadPreferences();
    return this.#preferences_initialization;
  }

  async #loadPreferences(): Promise<void> {
    try {
      const preferences = await loadDesktopPreferences(this.target_options.target_address);
      if (this.#disposed) return;
      runInAction(() => {
        this.navigation.applyPreferences(preferences);
        this.desktop_lifecycle.applyPreferences(preferences);
        this.new_session_drafts.applyDefaults(
          this.files.desktop ? preferences.default_approval_mode : "auto",
          this.files.desktop ? preferences.last_model_selection : null,
        );
      });
      this.#workspace_snapshot = this.local_files.desktop ? parseDesktopWorkspace(preferences.desktop_workspace, this.target_options.target_address ?? "local") : null;
      this.assistants.restore(this.local_files.desktop ? this.#workspace_snapshot?.assistant_view : preferences.assistant_view);
      if (this.#workspace_snapshot) this.pins.load(this.#workspace_snapshot.pins);
      this.#pending_snapshot = this.target_options.restore_resources === false ? null : viewingSnapshot(preferences.resource_workspace, this.files.desktop, this.files.native_host);
    } catch (failure) {
      this.#preferences_read_failed = true;
      runInAction(() => { this.interaction_error = `桌面状态读取失败：${displayError(failure)}`; });
    }
  }

  #restoreResourceSnapshot(): Promise<void> {
    return this.#resource_restore ??= this.#restoreConnectedResources();
  }

  async #restoreConnectedResources(): Promise<void> {
    if (this.#disposed) return;
    try {
      if (this.#workspace_snapshot && this.target_options.restore_resources !== false) {
        for (const saved of this.#workspace_snapshot.devices) {
          if (this.#disposed) return;
          const context = saved.device ? this.network.context(saved.device) : null;
          runInAction(() => { (context?.sidebar ?? this.navigation).expanded_workspaces.replace(saved.expanded); });
          const snapshot = viewingSnapshot(saved.resources, this.local_files.desktop, !saved.device && this.local_files.native_host);
          if (snapshot) await (context?.resources ?? this.local_resource_workspace).restoreSnapshot(snapshot);
        }
        await this.connectReadingResources();
      } else if (this.#pending_snapshot) await this.local_resource_workspace.restoreSnapshot(this.#pending_snapshot);
    } catch (failure) {
      runInAction(() => { this.interaction_error = `右栏恢复失败：${displayError(failure)}`; });
    } finally {
      this.#pending_snapshot = null;
      this.#preferences_ready = !this.#disposed && !this.#preferences_read_failed;
      this.#discardUnavailableDefaultModel();
    }
  }

  toggleWorkspace(workspace_id: WorkspaceId): void {
    this.sidebar_navigation.toggleWorkspace(workspace_id);
    this.#schedulePreferencesSave();
  }

  toggleLeftSidebar(): void {
    this.navigation.toggleLeftSidebar();
    this.#schedulePreferencesSave();
  }

  toggleRightSidebar(): void {
    this.navigation.toggleRightSidebar();
    this.#schedulePreferencesSave();
  }

  openRightSidebar(): void {
    const previous = this.navigation.right_sidebar_open;
    this.navigation.openRightSidebar();
    if (this.navigation.right_sidebar_open !== previous) {
      this.#schedulePreferencesSave();
    }
  }

  closeRightSidebarOverlay(): void {
    this.navigation.closeRightSidebarOverlay();
  }

  setPaneOrder(order: import("./NavigationStore").WorkspacePaneOrder): void {
    if (this.navigation.pane_order === order) return;
    this.navigation.setPaneOrder(order);
  }

  swapPaneOrder(): void {
    this.navigation.swapPaneOrder();
  }

  setMainPaneHidden(hidden: boolean): void {
    const previous_right_open = this.navigation.right_sidebar_open;
    this.navigation.setMainPaneHidden(hidden);
    if (this.navigation.right_sidebar_open !== previous_right_open) {
      this.#schedulePreferencesSave();
    }
  }

  toggleMainPaneHidden(): void {
    this.setMainPaneHidden(!this.navigation.main_pane_hidden);
  }

  setSidebarWidth(side: "left" | "right", width: number, persist = false): void {
    this.navigation.setSidebarWidth(side, width);
    if (persist) this.#schedulePreferencesSave();
  }

  resetSidebarWidth(side: "left" | "right"): void {
    this.navigation.resetSidebarWidth(side);
    this.#schedulePreferencesSave();
  }

  resetSidebarLayout(): void {
    this.navigation.resetSidebarLayout();
    this.#schedulePreferencesSave();
  }

  #notification_navigation = 0;

  notificationScopeFor(client: RuntimeClient | null): string | null {
    return client ? JSON.stringify([client.address, client.instance_id, client.login_context, client.target_device]) : null;
  }

  notificationScope(): string | null { return this.notificationScopeFor(this.#runtime?.client); }

  notificationDevice(scope: string): string | null | undefined {
    if (this.#disposed || !this.#local_runtime.client) return undefined;
    try {
      const value: unknown = JSON.parse(scope);
      const local = this.#local_runtime.client;
      if (!Array.isArray(value) || value.length !== 4 || value[0] !== local.address
        || value[1] !== local.instance_id || value[2] !== local.login_context) return undefined;
      const device: unknown = value[3];
      return device === null || (typeof device === "string" && this.network.devices.some((item) => item.id === device && item.enabled))
        ? device : undefined;
    } catch { return undefined; }
  }

  notificationClient(scope: string): RuntimeClient | null {
    if (this.#disposed) return null;
    const clients = [this.#local_runtime.client, ...[...this.network.contexts.values()].map((context) => context.runtime.client)];
    return clients.find((client) => this.notificationScopeFor(client) === scope) ?? null;
  }

  async openActivityNotification(id: string): Promise<boolean> {
    const item = this.activity_inbox.items.find((entry) => entry.id === id);
    if (!item) return false;
    this.activity_inbox.markRead(id);
    const { destination } = item;
    if (destination.type === "collaboration_session") {
      // 纵深防线：绝不允许通过协作通知误打开助理内部 controller 会话；若命中则改切入真正的助理模式。
      const client = this.notificationClient(destination.scope);
      if (client) {
        const check = await client.command({
          type: "get_session",
          payload: { session_id: destination.target.owner.session_id },
        }).catch(() => null);
        const session = check?.payload.session;
        if (session && (session.role === "controller" || Boolean(session.proxy))) {
          await this.assistants.list();
          const matched = this.assistants.items.find((entry) => entry.name === session.title);
          if (matched) {
            this.settings.close();
            this.assistants.select(matched.assistant_id);
            this.activity_inbox.markDestinationRead({ type: "assistant", assistant_id: matched.assistant_id });
            this.activity_inbox.bumpNavigationRevision();
            return true;
          }
          return false;
        }
      }
      const opened = await this.openNotificationTarget(destination.target);
      if (opened) {
        this.activity_inbox.markDestinationRead({
          type: "collaboration_session",
          scope: destination.scope,
          session_id: destination.target.owner.session_id,
        });
        this.activity_inbox.bumpNavigationRevision();
      }
      return opened;
    }
    this.settings.close();
    if (destination.type === "assistant") {
      await this.assistants.list();
      if (!this.assistants.items.some((entry) => entry.assistant_id === destination.assistant_id)) {
        this.showInteractionError("该助理已不存在或已删除。");
        return false;
      }
      this.assistants.select(destination.assistant_id);
      this.activity_inbox.markDestinationRead({ type: "assistant", assistant_id: destination.assistant_id });
      this.activity_inbox.bumpNavigationRevision();
      return true;
    }
    await this.assistants.groups.list();
    if (!this.assistants.groups.find(destination.group_id)) {
      this.showInteractionError("该助理群聊已解散。");
      return false;
    }
    this.assistants.selectGroup(destination.group_id);
    this.activity_inbox.markDestinationRead({ type: "assistant_group", group_id: destination.group_id });
    this.activity_inbox.bumpNavigationRevision();
    return true;
  }

  async openNotificationTarget(target: NotificationTarget): Promise<boolean> {
    if (this.composer_pending || this.pending_session_action) return false;
    const device = this.notificationDevice(target.scope);
    if (device === undefined) return false;
    const generation = ++this.#notification_navigation;
    const selection = () => JSON.stringify([this.navigation.target_device, this.navigation.selected_session_id, this.navigation.selected_draft_key, this.navigation.selected_child_task_id]);
    const previous_selection = selection();
    if (device && !this.notificationClient(target.scope)) await this.network.ensureConnected(device);
    const client = this.notificationClient(target.scope);
    if (!client || this.#disposed || generation !== this.#notification_navigation || selection() !== previous_selection) return false;
    const projection = device ? this.network.context(device).projection : this.local_projection;
    const result = await client.command({ type: "get_session_view", payload: { session_id: target.owner.session_id } });
    if (this.#disposed || client !== this.notificationClient(target.scope)
      || generation !== this.#notification_navigation || selection() !== previous_selection) return false;
    const view = result.payload.snapshot.value;
    if (view.session.session_id !== target.owner.session_id) throw new Error("通知来源会话不匹配。");
    runInAction(() => {
      projection.applySessionSnapshot(result.payload.snapshot);
      this.transient_focus.clear();
      this.interaction_error = null;
      this.navigation.setListMode(view.session.lifecycle === "archived" ? "archived" : "active");
      this.navigation.selectSession(target.owner.session_id, true, device);
      this.settings.close();
      if (target.kind === "approval" && !view.approvals.items.some((item) => item.approval_id === target.approval_id)) {
        this.interaction_error = "这项审批已处理或已失效，当前显示会话最新状态。";
      }
    });
    // 协作模式下也可能开着新建助理页，统一由切换模式检查未保存的修改。
    if (this.assistants.mode !== "collaboration" || this.assistants.settings) this.assistants.setMode("collaboration");
    // 子任务审批仍位于父会话唯一的审批区，不能创建第二份等待列表。
    if (target.kind !== "approval" && target.owner.type === "child_task") {
      await this.openChildTask(target.owner.session_id, target.owner.child_task_id);
    }
    return true;
  }

  async selectSession(session_id: SessionId, target_device: string | null = this.navigation.target_device): Promise<void> {
    if (target_device !== this.navigation.target_device && (this.pending_session_action || this.composer_pending)) { this.showInteractionError("请等待当前操作完成后切换会话设备。"); return; }
    if (target_device) this.network.context(target_device);
    this.transient_focus.clear();
    this.interaction_error = null;
    this.conversation_search.reset();
    this.#conversation_search_revision++;
    this.navigation.selectSession(session_id, true, target_device);
    if (target_device) await this.network.ensureConnected(target_device);
    if (this.navigation.target_device !== target_device || this.navigation.selected_session_id !== session_id) return;
    await this.#runtime.loadSession(session_id);
  }

  async openChildTask(session_id: SessionId, child_task_id: ChildTaskId): Promise<void> {
    const device = this.navigation.target_device;
    this.transient_focus.clear();
    if (this.navigation.selected_session_id !== session_id) {
      await this.selectSession(session_id);
    }
    if (this.navigation.target_device !== device || this.navigation.selected_session_id !== session_id) return;
    this.navigation.openChildTask(child_task_id);
    await this.#runtime.loadChildTask(session_id, child_task_id);
  }

  closeChildTask(): void {
    this.transient_focus.clear();
    this.navigation.closeChildTask();
  }

  async navigateBack(): Promise<void> {
    if (this.pending_session_action || this.composer_pending) return;
    this.transient_focus.clear();
    const previous = this.navigation.conversation_history[this.navigation.conversation_history_index - 1];
    if (previous?.target_device) this.network.context(previous.target_device);
    const location = this.navigation.goBack();
    if (location) {
      if (await this.#loadConversationLocation(location)) await this.#runtime.loadSession(location.session_id);
    }
  }

  async navigateForward(): Promise<void> {
    if (this.pending_session_action || this.composer_pending) return;
    this.transient_focus.clear();
    const next = this.navigation.conversation_history[this.navigation.conversation_history_index + 1];
    if (next?.target_device) this.network.context(next.target_device);
    const location = this.navigation.goForward();
    if (location) {
      if (await this.#loadConversationLocation(location)) await this.#runtime.loadSession(location.session_id);
    }
  }

  async searchConversationHistory(reset = true): Promise<void> {
    const client = this.#runtime.client;
    const session_id = this.navigation.selected_session_id;
    const query = this.conversation_search.query.trim();
    if (!client || !session_id || !query) {
      return;
    }
    const offset = reset ? 0 : this.conversation_search.next_offset;
    if (offset === null) {
      return;
    }
    const revision = ++this.#conversation_search_revision;
    const scope = this.conversation_search.scope;
    this.conversation_search.beginSearch(reset);
    try {
      const result = await client.command({
        type: "search_conversation_history",
        payload: { session_id, query, scope, offset, limit: 40 },
      });
      if (
        revision !== this.#conversation_search_revision || client !== this.#runtime.client
        || query !== this.conversation_search.query.trim()
        || scope !== this.conversation_search.scope
      ) {
        return;
      }
      runInAction(() => this.conversation_search.applySearch(
        result.payload.items,
        result.payload.next_offset,
        result.payload.partial,
        reset,
      ));
    } catch (error: unknown) {
      if (revision === this.#conversation_search_revision && client === this.#runtime.client) {
        runInAction(() => this.conversation_search.failSearch(displayError(error)));
      }
    }
  }

  async selectConversationHistoryHit(hit: ConversationHistoryHit): Promise<void> {
    this.conversation_search.selectHit(hit);
    if (!hit.message_id) {
      await this.openConversationHistoryHit(hit);
      return;
    }
    const client = this.#runtime.client;
    const session_id = this.navigation.selected_session_id;
    if (!client || !session_id) {
      this.conversation_search.failRecall("Runtime 当前不可用。");
      return;
    }
    this.conversation_search.beginRecall();
    try {
      const result = await client.command({
        type: "get_conversation_recall_window",
        payload: {
          session_id,
          owner: hit.owner,
          message_id: hit.message_id,
          before: 3,
          after: 3,
        },
      });
      if (client === this.#runtime.client && this.conversation_search.selected_hit === hit) runInAction(() => this.conversation_search.applyRecall(result.payload));
    } catch (error: unknown) {
      if (client === this.#runtime.client) runInAction(() => this.conversation_search.failRecall(displayError(error)));
    }
  }

  async openConversationHistoryHit(hit: ConversationHistoryHit): Promise<void> {
    const message_id = hit.message_id;
    const location: ConversationLocation = {
      session_id: hit.owner.session_id,
      child_task_id: hit.owner.type === "child_task" ? hit.owner.child_task_id : null,
      anchor_message_id: message_id,
      scroll_offset: null,
    };
    // 先确认来源仍可读取，再提交 UI 导航，避免失效结果把用户带离当前会话。
    if (!await this.#loadConversationLocation(location)) {
      return;
    }
    this.navigation.setListMode(hit.lifecycle === "archived" ? "archived" : "active");
    this.navigation.navigateTo(location);
    this.conversation_search.closeRecall();
    await this.#runtime.loadSession(location.session_id);
  }

  /** 打开 Runtime 已校验的 Recall 来源，并将当前位置压入 UI 导航历史栈。 */
  async openRecallNavigationTarget(target: RecallNavigationTarget): Promise<void> {
    const location: ConversationLocation = {
      session_id: target.owner.session_id,
      child_task_id: target.owner.type === "child_task" ? target.owner.child_task_id : null,
      anchor_message_id: target.message_id,
      scroll_offset: null,
    };
    if (!await this.#loadConversationLocation(location)) {
      return;
    }
    this.navigation.setListMode(target.lifecycle === "archived" ? "archived" : "active");
    this.navigation.navigateTo(location);
    await this.#runtime.loadSession(location.session_id);
  }

  async locateTextQuoteSource(session_id: SessionId, quote: QuotedTextSnapshot): Promise<boolean> {
    const source_session_id = quote.source_owner.session_id;
    if (!quote.source_available || source_session_id !== session_id) return false;
    this.transient_focus.clear();
    const location: ConversationLocation = {
      session_id: source_session_id,
      child_task_id: quote.source_owner.type === "child_task"
        ? quote.source_owner.child_task_id
        : null,
      anchor_message_id: quote.source_message_id,
      scroll_offset: null,
    };
    if (!await this.#loadConversationLocation(location, quote.source_generation)) return false;
    runInAction(() => {
      this.navigation.navigateTo(location);
      this.transient_focus.focus(quote);
    });
    await this.#runtime.loadSession(location.session_id);
    return true;
  }

  async locateHistoryEditMessage(session_id: SessionId, message_id: MessageId, generation?: number): Promise<boolean> {
    return this.locateConversationMessage(session_id, message_id, generation);
  }

  /** 按连续分页补齐当前会话锚点。 */
  async locateConversationMessage(session_id: SessionId, message_id: MessageId, generation?: number): Promise<boolean> {
    const client = this.#runtime.client;
    const device = this.navigation.target_device;
    const current = () => !this.#disposed && client === this.#runtime.client
      && device === this.navigation.target_device && session_id === this.navigation.selected_session_id
      && !this.navigation.selected_child_task_id;
    if (!client || !current()) return false;
    const loaded = await this.#loadConversationLocation({
      session_id, child_task_id: null, anchor_message_id: message_id, scroll_offset: null, target_device: device,
    }, generation, () => {});
    if (!loaded || !current()) return false;
    runInAction(() => this.navigation.requestConversationAnchor(message_id));
    return true;
  }

  async refreshHistoryEdit(session_id: SessionId, result: ReenterFromUserMessageResult): Promise<boolean> {
    const runtime = this.#runtime;
    const client = runtime.client;
    const projection = this.projection;
    if (!client || this.navigation.selected_session_id !== session_id || this.navigation.selected_child_task_id) return false;
    projection.noteConversationGeneration(session_id, result.generation);
    await runtime.loadSession(session_id);
    if (client !== runtime.client || runtime !== this.#runtime || this.navigation.selected_session_id !== session_id) return false;
    const history = projection.conversation_histories.get(session_id);
    if (!history || history.generation < result.generation) return false;
    const found = await this.locateHistoryEditMessage(session_id, result.user_message_id, history.generation);
    if (client !== runtime.client || runtime !== this.#runtime || this.navigation.selected_session_id !== session_id) return false;
    if (!found && history.generation === result.generation) return false;
    if (result.execution_error) this.showInteractionError(`修改已发送，执行未能继续：${result.execution_error.message}`);
    else if (!found) this.showInteractionError("修改已发送，历史随后发生了变化。");
    return true;
  }

  async cancelChildTask(session_id: SessionId, child_task_id: ChildTaskId): Promise<void> {
    await this.#run_interaction.cancelChildTask(session_id, child_task_id);
  }

  openNewSessionDraft(workspace_id: WorkspaceId | null = null, device: string | null = null): void {
    if (this.composer_pending || this.pending_session_action) return;
    const context = device ? this.network.context(device) : undefined;
    const drafts = context?.drafts ?? this.local_new_session_drafts;
    const projection = context?.projection ?? this.local_projection;
    this.transient_focus.clear();
    if (workspace_id) {
      const workspace = projection.workspaceSummary(workspace_id);
      if (!workspace || workspace.lifecycle !== "active") {
        this.interaction_error = "项目当前不可用，请选择其他项目。";
        return;
      }
    }
    const key = draftKeyForWorkspace(workspace_id);
    drafts.open(key);
    this.navigation.selectDraft(key, device);
    this.interaction_error = null;
    if (device) void this.network.ensureConnected(device).then(() => {
      if (this.navigation.target_device === device && this.navigation.selected_draft_key === key) void this.#loadNewSessionDraftSkills(key);
    });
    else void this.#loadNewSessionDraftSkills(key);
  }

  switchDraftDevice(device: string | null): void {
    if (device === this.network.self_device) device = null;
    if (device === this.navigation.target_device || this.composer_pending || this.pending_session_action) return;
    if (device && (!this.network.available || !this.network.devices.some((item) => item.id === device && item.enabled))) return;
    const source_store = this.new_session_drafts;
    const source_files = this.files;
    const source = source_store.get(this.navigation.selected_draft_key);
    if (source?.quotes.length) { this.showInteractionError("引用属于当前设备，请移除引用后再切换设备；原草稿会保留。"); return; }
    if (source?.materialization_attempt || source?.attachments.some((item) => item.state === "uploading" || item.attachment_id)) return;
    const context = device ? this.network.context(device) : undefined;
    const destination = context?.drafts ?? this.local_new_session_drafts;
    const files = context?.files ?? this.local_files;
    const existing = destination.get("unbound");
    if (source && (!existing || !isDraftCustomized(existing, destination.default_approval_mode, destination.default_model_selection))) {
      try {
        source_files.transferSelectionsTo(files, source.attachments.map((item) => item.selection_id));
        destination.takeContentFrom("unbound", source);
        source_store.remove(source.key);
      } catch (error) { this.showInteractionError(displayError(error)); return; }
    }
    this.openNewSessionDraft(null, device);
  }

  async clearNewSessionDraft(key: NewSessionDraftKey): Promise<void> {
    if (this.composer_pending || this.new_session_drafts.get(key)?.materialization_attempt) {
      this.interaction_error = "首次发送结果待确认，暂不能清空草稿。";
      return;
    }
    this.#draft_skill_requests.delete(key);
    this.#draft_mcp_requests.delete(key);
    const removed = this.new_session_drafts.remove(key);
    if (removed) await releaseDraftSelections(removed, this.files);
    if (this.navigation.selected_draft_key === key) {
      this.new_session_drafts.open(key);
    }
  }

  moveNewSessionDraft(source: NewSessionDraftKey, workspace_id: WorkspaceId | null, picker_pending = false): boolean {
    const target = draftKeyForWorkspace(workspace_id);
    if (source === target) return true;
    if (workspace_id && this.projection.workspaceSummary(workspace_id)?.lifecycle !== "active") {
      this.interaction_error = "目标项目当前不可用。";
      return false;
    }
    if (this.navigation.selected_draft_key !== source || this.composer_pending || picker_pending
      || this.new_session_drafts.get(source)?.attachments.some((item) => item.state === "uploading")
      || !this.resource_workspace.canMoveDraft(source, target)
      || !this.new_session_drafts.move(source, target)) {
      this.interaction_error = "无法移动草稿：目标已有内容或资源，或当前有选择、上传、发送操作。可取消移动并打开目标草稿。";
      return false;
    }
    this.#draft_skill_requests.delete(source);
    this.#draft_mcp_requests.delete(source);
    this.resource_workspace.moveDraft(source, target);
    this.navigation.selectDraft(target, this.navigation.target_device, false);
    this.interaction_error = null;
    void this.#loadNewSessionDraftSkills(target);
    void this.#verifyNewSessionDraftMcp(target);
    return true;
  }

  async materializeNewSessionDraft(key: NewSessionDraftKey, override_text?: string): Promise<boolean> {
    this.transient_focus.clear();
    const draft = this.new_session_drafts.get(key);
    const effective_text = override_text ?? draft?.text ?? "";
    if (
      !draft
      || this.navigation.selected_draft_key !== key
      || this.connection.state !== "connected"
      || this.composer_pending
    ) {
      return false;
    }
    if (!this.connection.capabilities?.features?.includes("session_materialization")) {
      this.interaction_error = "当前 Runtime 不支持新会话首次发送，请重启或完成应用更新。";
      return false;
    }
    if (!effective_text.trim() && draft.attachments.length === 0 && draft.quotes.length === 0) {
      return false;
    }
    const previous_attempt = draft.materialization_attempt;
    let active_attempt = previous_attempt;
    const client = this.#runtime.client;
    const instance_id = this.connection.instance_id;
    if (!client || !instance_id) return false;
    const sameOwner = () => client === this.#runtime.client && instance_id === this.connection.instance_id
      && !this.#disposed;
    this.composer_pending = true;
    this.interaction_error = null;
    try {
      let result: SessionMaterializationResult | null = null;
      if (previous_attempt) {
        const recovered = await client.command({
          type: "get_session_materialization",
          payload: { idempotency_key: previous_attempt.idempotency_key },
        });
        if (!sameOwner() || this.new_session_drafts.get(key)?.materialization_attempt !== previous_attempt) return false;
        result = recovered.payload.materialization;
      }
      if (!result) {
        if (!previous_attempt) {
          if (draft.selected_skill_name && (draft.skill_status !== "ready"
            || !draft.skill_options.some((skill) => skill.name === draft.selected_skill_name))) {
            throw new Error("所选技能在当前项目不可用，请移除或重新选择。");
          }
          if (draft.selected_mcp) {
            const available = await this.listMcpServerOptions({
              context: { type: "new_session", payload: { workspace_id: draft.workspace_id ?? undefined } },
              variant: draft.variant,
            });
            const current_draft = this.new_session_drafts.get(key);
            if (!sameOwner() || !current_draft || current_draft.workspace_id !== draft.workspace_id
              || current_draft.selected_mcp?.server_key !== draft.selected_mcp.server_key
              || current_draft.text !== draft.text || current_draft.variant !== draft.variant) return false;
            const mcp_available = available.some((server) => server.server_key === draft.selected_mcp?.server_key);
            this.new_session_drafts.setSelectedMcpAvailability(key, draft.selected_mcp.server_key, mcp_available);
            if (!mcp_available) {
              throw new Error("所选 MCP 服务在当前项目不可用，请移除或重新选择。");
            }
          }
        }
        const manifest = previous_attempt ?? materializationManifest(draft, override_text);
        active_attempt = manifest;
        if (!previous_attempt) this.new_session_drafts.beginMaterialization(key, manifest);
        if (!sameOwner() || this.new_session_drafts.get(key)?.materialization_attempt !== manifest) return false;
        this.new_session_drafts.setAttachmentTransferState(key, "uploading");
        result = await this.files.materializeNewSession(manifest, createOperationId("materialize"));
      }
      if (!sameOwner() || this.new_session_drafts.get(key)?.materialization_attempt !== active_attempt) return false;
      runInAction(() => {
        // 物化已可靠成功，先转移标签 owner 再改导航；活跃 PTY/浏览器不重新创建。
        this.resource_workspace.transferDraft(key, result.session.session_id);
        void this.resource_workspace.flushSessionUiAppsSync(result.session.session_id);
        this.new_session_drafts.remove(key);
        if (this.navigation.selected_draft_key === key) this.navigation.selectSession(result.session.session_id, false);
        if (result.session.workspace_id) {
          this.navigation.ensureWorkspaceExpanded(result.session.workspace_id);
        }
      });
      try {
        if (sameOwner()) await this.#runtime.loadApplication();
        if (sameOwner()) await this.#runtime.loadSession(result.session.session_id);
      } catch (error: unknown) {
        if (sameOwner()) runInAction(() => this.connection.markDisconnected(displayError(error)));
      }
      this.#schedulePreferencesSave();
      return true;
    } catch (error: unknown) {
      const message = displayError(error);
      runInAction(() => {
        if (!sameOwner()) return;
        if (!previous_attempt && !(error instanceof NativeResourceFailure && (error.code === "materialization_response_unknown" || error.outcome === "unknown"))) {
          this.new_session_drafts.clearMaterializationAttempt(key);
        }
        this.new_session_drafts.setAttachmentTransferState(key, "failed", message);
        this.interaction_error = message;
      });
      return false;
    } finally {
      runInAction(() => {
        this.composer_pending = false;
      });
    }
  }

  async forkSession(
    session_id: SessionId,
    fork_point: MessageId,
    expected_generation: number,
  ): Promise<SessionId | null> {
    return this.#session_management.forkSession(session_id, fork_point, expected_generation);
  }

  async prepareDeleteSession(
    session_id: SessionId,
    device: string | null = this.navigation.target_device,
  ): Promise<PrepareDeleteSessionResult | null> {
    return this.#sessionManagementFor(device).prepareDeleteSession(session_id);
  }

  async deleteSession(
    prepared: PrepareDeleteSessionResult,
    device: string | null = this.navigation.target_device,
  ): Promise<boolean> {
    const deleted = await this.#sessionManagementFor(device).deleteSession(prepared);
    if (deleted) {
      this.navigation.clearPaneLayoutForSession(prepared.session.session_id, device);
    }
    if (deleted && this.local_files.desktop && this.pins.has(prepared.session.session_id, device)) {
      const existing = this.pins.value.items.find(
        (item) => item.device === device && item.session_id === prepared.session.session_id,
      );
      if (existing) void this.pins.set(existing, false);
    }
    return deleted;
  }

  clearSession(session_id: SessionId, expected_generation: number): Promise<ClearSessionResult | null> {
    return this.#session_management.clearSession(session_id, expected_generation);
  }

  compactSession(session_id: SessionId, expected_generation: number): Promise<CompactSessionOutcome | null> {
    return this.#session_management.compactSession(session_id, expected_generation);
  }

  generateSessionTitle(session_id: SessionId): Promise<boolean> {
    return this.#session_management.generateSessionTitle(session_id);
  }

  cancelSessionCompaction(session_id: SessionId, operation_id: string): Promise<boolean> {
    return this.#session_management.cancelSessionCompaction(session_id, operation_id);
  }

  clearSessionNotice(session_id?: SessionId): void {
    if (!session_id || this.session_notice?.session_id === session_id) {
      this.session_notice = null;
    }
  }

  #sessionManagementFor(device: string | null): SessionManagementController {
    return device === this.navigation.target_device
      ? this.#session_management
      : this.#workspaceManagement(device);
  }

  #workspaceManagement(device: string | null): SessionManagementController {
    const context = device ? this.network.context(device) : undefined;
    return new SessionManagementController({
      connection: context?.connection ?? this.local_connection, runtime: context?.runtime ?? this.#local_runtime,
      resources: context?.resources ?? this.local_resource_workspace, files: context?.files ?? this.local_files,
      navigation: this.navigation, state: this, save_preferences: () => this.#schedulePreferencesSave(),
      select_draft: (id) => this.openNewSessionDraft(id, device),
      select_session: (id) => this.selectSession(id, device),
    });
  }

  workspaceProjection(device: string | null) { return device ? this.network.context(device).projection : this.local_projection; }

  addWorkspace(device: string | null = this.navigation.target_device): void {
    if (this.pending_workspace_action || this.pending_session_action) return;
    this.workspace_editor = { device, mode: "create", primary_directory: null };
  }

  openWorkspaceEditor(workspace_id: WorkspaceId, device: string | null = this.navigation.target_device): void {
    this.workspace_editor = { device, mode: "edit", workspace_id };
  }

  closeWorkspaceEditor(): void {
    if (!this.pending_workspace_action) this.workspace_editor = null;
  }

  async chooseWorkspaceDirectory(initial_path: string | null = null): Promise<string | null> {
    const device = this.workspace_editor ? this.workspace_editor.device : this.navigation.target_device;
    const files = device ? this.network.context(device).files : this.local_files;
    if (files.native_host) return this.#session_management.chooseWorkspaceDirectory();
    if (this.directory_picker || this.#disposed) return null;
    return new Promise((resolve) => runInAction(() => { this.directory_picker = {files, initial_path, resolve}; }));
  }

  finishDirectorySelection(path: string | null): void {
    const picker = this.directory_picker; this.directory_picker = null;
    picker?.resolve(path);
  }

  async saveWorkspaceEditor(input: Readonly<{
    label: string;
    primary_directory: string | null;
    additional_directories: string[];
  }>): Promise<boolean> {
    const editor = this.workspace_editor;
    if (!editor) return false;
    const management = this.#workspaceManagement(editor.device);
    const saved = editor.mode === "create"
      ? await management.registerWorkspace(input)
      : await management.updateWorkspace({ workspace_id: editor.workspace_id, ...input }) !== null;
    if (saved) {
      runInAction(() => {
        this.workspace_editor = null;
      });
    }
    return saved;
  }

  async removeWorkspace(workspace_id: WorkspaceId, device: string | null = this.network.browsing_device): Promise<boolean> {
    const context = device ? this.network.context(device) : undefined;
    const drafts = context?.drafts ?? this.local_new_session_drafts;
    const files = context?.files ?? this.local_files;
    const key = draftKeyForWorkspace(workspace_id);
    if (this.composer_pending || drafts.get(key)?.materialization_attempt) {
      this.interaction_error = "该项目仍有待确认的首次发送，暂不能移除。";
      return false;
    }
    const removed = await this.#workspaceManagement(device).removeWorkspace(workspace_id);
    if (removed) {
      const draft = drafts.get(key)?.materialization_attempt
        ? null : drafts.remove(key);
      if (draft) await releaseDraftSelections(draft, files);
    }
    return removed;
  }

  listRemovedWorkspaces(device: string | null = this.network.browsing_device): Promise<WorkspaceSummary[] | null> {
    return this.#workspaceManagement(device).listRemovedWorkspaces();
  }

  restoreWorkspace(workspace_id: WorkspaceId, device: string | null = this.network.browsing_device): Promise<boolean> {
    return this.#workspaceManagement(device).restoreWorkspace(workspace_id);
  }

  async openWorkspace(workspace_id: WorkspaceId): Promise<void> {
    if (this.network.browsing_device) { this.showInteractionError("远端路径不能在本机直接打开，请先下载文件。"); return; }
    await this.#workspaceManagement(null).openWorkspace(workspace_id);
  }

  async openSessionWorkspaceDirectory(session_id: SessionId, directory_index: number): Promise<void> {
    if (this.remote_device) { this.showInteractionError("远端路径不能在本机直接打开，请先下载文件。"); return; }
    await this.#session_management.openSessionWorkspaceDirectory(session_id, directory_index);
  }

  async openSessionResourceInSystem(
    session_id: SessionId,
    locator: SessionResourceLocator,
  ): Promise<void> {
    this.interaction_error = null;
    try {
      if (this.remote_device) throw new Error("远端路径不能在本机直接打开，请先下载文件。");
      await openNativeSessionResourceInSystem(session_id, locator);
    } catch (error: unknown) {
      runInAction(() => {
        this.interaction_error = displayError(error);
      });
    }
  }

  async copySessionResourcePath(
    session_id: SessionId,
    locator: SessionResourceLocator,
  ): Promise<void> {
    this.interaction_error = null;
    try {
      if (this.remote_device) throw new Error("远端路径不能在本机直接打开，请先下载文件。");
      await copyNativeSessionResourcePath(session_id, locator);
    } catch (error: unknown) {
      runInAction(() => {
        this.interaction_error = displayError(error);
      });
    }
  }

  async copyWorkspacePath(path: string): Promise<void> {
    await this.#session_management.copyWorkspacePath(path);
  }

  async copySessionId(session_id: SessionId): Promise<boolean> {
    return this.#session_management.copySessionId(session_id);
  }

  clearInteractionError(): void {
    this.interaction_error = null;
  }

  showInteractionError(message: string): void {
    this.interaction_error = message;
  }

  async submitInput(
    session_id: SessionId,
    message: string,
    variant: AgentVariant,
    attachment_ids: readonly AttachmentId[] = [],
    mode: SubmitInputMode = "normal",
    skill_name: string | null = null,
    quotes: readonly QuotedTextSnapshot[] = [],
    mcp_server_key: McpServerKey | null = null,
    delivery?: InputDelivery,
    on_accepted?: () => void,
  ): Promise<boolean> {
    this.transient_focus.clear();
    await this.reading_resources.flushSessionUiAppsSync(session_id);
    return this.#run_interaction.submitInput(
      session_id,
      message,
      variant,
      attachment_ids,
      mode,
      skill_name,
      quotes,
      mcp_server_key,
      delivery,
      on_accepted,
    );
  }

  isEphemeralSideChat(session_id: SessionId): boolean {
    return this.ephemeral_side_chat_ids.has(session_id);
  }

  watchSideChatSession(session_id: SessionId): () => void {
    return this.#runtime.watchSession(session_id);
  }

  openSubordinateSideChat(replace_new_tab_key?: string): SideChatController | null {
    const parent_session_id = this.navigation.selected_session_id;
    const parent_summary = parent_session_id ? this.projection.sessionSummary(parent_session_id) : undefined;
    const history = parent_session_id ? this.projection.conversation_histories.get(parent_session_id) : undefined;
    const last_forkable = history
      ? [...history.items].reverse().find((item) => item.type === "assistant" && item.can_fork)
      : undefined;
    const draft_workspace_id = !parent_session_id && this.navigation.selected_draft_key
      ? this.new_session_drafts.get(this.navigation.selected_draft_key)?.workspace_id ?? null
      : null;
    const controller = this.reading_resources.openSideChat(
      {
        parent_session_id,
        parent_title: parent_summary?.title ?? null,
        fork_point_message_id: last_forkable?.message_id ?? null,
        fork_generation: last_forkable && history ? history.generation : null,
        inherited_count: history?.items.length ?? 0,
        workspace_id: parent_summary?.workspace_id ?? draft_workspace_id,
        title: "Side chat",
        ephemeral: true,
      },
      undefined,
      replace_new_tab_key,
    );
    const has_parent_template = Boolean(parent_session_id && this.projection.session_views.has(parent_session_id));
    this.openRightSidebar();
    // 已有父会话（尤其是长会话）时采用延迟 Fork：点击打开 0ms 即显输入框，
    // 等首次发送消息或显式修改配置时再在后端执行 fork_session，彻底消除长会话打开卡顿与无效磁盘复制。
    if (controller && !controller.session_id && !has_parent_template) {
      void this.materializeSubordinateSideChat(controller);
    }
    return controller;
  }

  openSessionInSideChat(session_id: SessionId, replace_new_tab_key?: string): SideChatController | null {
    const summary = this.projection.sessionSummary(session_id);
    const controller = this.reading_resources.openSideChat(
      {
        session_id,
        workspace_id: summary?.workspace_id ?? null,
        title: summary?.title ?? "侧边对话",
        ephemeral: false,
      },
      undefined,
      replace_new_tab_key,
    );
    this.openRightSidebar();
    return controller;
  }

  materializeSubordinateSideChat(controller: SideChatController): Promise<SessionId | null> {
    if (controller.session_id) return Promise.resolve(controller.session_id);
    const inflight = this.#side_chat_init_promises.get(controller.id);
    if (inflight) return inflight;
    const task = this.#materializeSubordinateSideChatInternal(controller).finally(() => {
      if (this.#side_chat_init_promises.get(controller.id) === task) {
        this.#side_chat_init_promises.delete(controller.id);
      }
    });
    this.#side_chat_init_promises.set(controller.id, task);
    return task;
  }

  async #materializeSubordinateSideChatInternal(controller: SideChatController): Promise<SessionId | null> {
    if (controller.session_id) return controller.session_id;
    const client = this.#runtime.client;
    if (!client || this.connection.state !== "connected" || controller.initializing || controller.disposed) {
      return null;
    }
    controller.setInitializing(true);
    controller.setError(null);
    try {
      let target_session_id: SessionId | null = null;
      if (controller.parent_session_id) {
        const tryFork = async (fork_point: MessageId, expected_generation: number) => {
          const forked = await client.command({
            type: "fork_session",
            payload: {
              session_id: controller.parent_session_id!,
              fork_point,
              expected_generation,
            },
          });
          return forked.payload.session.session_id;
        };
        if (controller.fork_point_message_id && controller.fork_generation !== null) {
          try {
            target_session_id = await tryFork(controller.fork_point_message_id, controller.fork_generation);
          } catch (fork_error: unknown) {
            const latest_history = this.projection.conversation_histories.get(controller.parent_session_id);
            // 优先使用最初记录的开启前 fork_point 配合最新 generation 重试，严格保持「开启前上下文」语义；
            // 若原锚点已被清空/编辑才退回最新可分支消息。
            if (latest_history && latest_history.generation !== controller.fork_generation) {
              try {
                target_session_id = await tryFork(controller.fork_point_message_id, latest_history.generation);
              } catch {
                const latest_forkable = [...latest_history.items].reverse().find((item) => item.type === "assistant" && item.can_fork);
                if (latest_forkable && latest_forkable.message_id !== controller.fork_point_message_id) {
                  target_session_id = await tryFork(latest_forkable.message_id, latest_history.generation);
                } else {
                  throw fork_error;
                }
              }
            } else {
              const latest_forkable = latest_history
                ? [...latest_history.items].reverse().find((item) => item.type === "assistant" && item.can_fork)
                : undefined;
              if (latest_forkable && latest_history && latest_forkable.message_id !== controller.fork_point_message_id) {
                target_session_id = await tryFork(latest_forkable.message_id, latest_history.generation);
              } else {
                throw fork_error;
              }
            }
          }
        }
      }
      if (!target_session_id) {
        const parent_summary = controller.parent_session_id
          ? this.projection.sessionSummary(controller.parent_session_id)
          : undefined;
        const created = await client.command({
          type: "create_session",
          payload: {
            title: "Side chat",
            model_selection: parent_summary?.model_selection ?? null,
            workspace_id: controller.workspace_id,
          },
        });
        target_session_id = created.payload.session.session_id;
      }
      if (controller.disposed) {
        if (controller.ephemeral) {
          runInAction(() => {
            this.ephemeral_side_chat_ids.add(target_session_id!);
          });
          this.#persistEphemeralSideChats();
          void this.releaseEphemeralSideChat(target_session_id);
        }
        return null;
      }
      if (controller.ephemeral) {
        runInAction(() => {
          this.ephemeral_side_chat_ids.add(target_session_id!);
        });
        this.#persistEphemeralSideChats();
      }
      controller.bindSession(target_session_id);
      // 同步占住一次会话订阅并在后台拉取快照，不阻塞首次消息发送。
      const release_init_watch = this.#runtime.watchSession(target_session_id);
      window.setTimeout(release_init_watch, 0);
      return target_session_id;
    } catch (error: unknown) {
      if (!controller.disposed) {
        controller.setError(displayError(error));
      }
      return null;
    } finally {
      controller.setInitializing(false);
    }
  }

  promoteSideChat(controller: SideChatController): void {
    const session_id = controller.session_id;
    controller.promote();
    if (session_id && this.ephemeral_side_chat_ids.has(session_id)) {
      runInAction(() => {
        this.ephemeral_side_chat_ids.delete(session_id);
      });
      this.#persistEphemeralSideChats();
      void this.#runtime.loadApplication();
    }
  }

  async swapSideChatWithMain(controller: SideChatController): Promise<void> {
    const target_session_id = controller.session_id ?? await this.materializeSubordinateSideChat(controller);
    if (!target_session_id) return;
    const previous_main_id = this.navigation.selected_session_id;
    const previous_main = previous_main_id ? this.projection.sessionSummary(previous_main_id) : undefined;
    // 升格为常驻会话后再切入主窗口，确保不会在关闭右侧标签时被误删。
    this.promoteSideChat(controller);
    await this.selectSession(target_session_id);
    if (previous_main_id && previous_main_id !== target_session_id) {
      this.reading_resources.openSideChat({
        session_id: previous_main_id,
        workspace_id: previous_main?.workspace_id ?? null,
        title: previous_main?.title ?? "侧边对话",
        ephemeral: false,
      });
      this.openRightSidebar();
    }
  }

  async releaseEphemeralSideChat(session_id: SessionId): Promise<void> {
    if (this.#releasing_side_chats.has(session_id)) return;
    const client = this.#local_runtime.client;
    if (!client || this.local_connection.state !== "connected") {
      // Runtime 暂不可达时保留在持久化集合中，下次连接后自动清理，避免残留孤儿会话。
      runInAction(() => {
        this.ephemeral_side_chat_ids.add(session_id);
      });
      this.#persistEphemeralSideChats();
      return;
    }
    this.#releasing_side_chats.add(session_id);
    try {
      const view = this.local_projection.session_views.get(session_id);
      const summary = this.local_projection.sessionSummary(session_id);
      const active_run_id = this.local_live_execution.activeRunId(
        session_id,
        view?.session.active_run_id ?? summary?.active_run_id ?? null,
      );
      if (active_run_id) {
        await client.command({
          type: "interrupt_run",
          payload: { session_id, run_id: active_run_id },
        }).catch(() => undefined);
      }
      for (let attempt = 0; attempt < 8; attempt += 1) {
        try {
          const prepared = await client.command({
            type: "prepare_delete_session",
            payload: { session_id },
          });
          await client.command({
            type: "delete_session",
            payload: {
              session_id,
              confirmation_token: prepared.payload.confirmation_token,
            },
          });
          break;
        } catch (error: unknown) {
          const code = error instanceof RuntimeClientError ? error.code : null;
          if (code === "session_not_found" || code === "not_found") {
            break;
          }
          if (code === "session_not_idle" && attempt < 7) {
            await new Promise((resolve) => window.setTimeout(resolve, 350));
            continue;
          }
          return;
        }
      }
      runInAction(() => {
        this.ephemeral_side_chat_ids.delete(session_id);
      });
      this.#persistEphemeralSideChats();
      void this.#local_runtime.loadApplication();
    } finally {
      this.#releasing_side_chats.delete(session_id);
    }
  }

  async #cleanupOrphanEphemeralSideChats(): Promise<void> {
    if (this.ephemeral_side_chat_ids.size === 0) return;
    const active_side_chat_ids = new Set<SessionId>();
    for (const side_chat of this.local_resource_workspace.side_chats.values()) {
      if (side_chat.session_id) active_side_chat_ids.add(side_chat.session_id);
    }
    const orphans = [...this.ephemeral_side_chat_ids].filter((id) => !active_side_chat_ids.has(id));
    for (const orphan_id of orphans) {
      await this.releaseEphemeralSideChat(orphan_id);
    }
  }

  #persistEphemeralSideChats(): void {
    writeStoredEphemeralSideChats([...this.ephemeral_side_chat_ids]);
  }

  async exportSession(
    session_id: SessionId,
    title: string,
    device: string | null = this.navigation.target_device,
  ): Promise<boolean> {
    return this.#sessionManagementFor(device).exportSession(session_id, title);
  }

  async listWorkspaceOptions(target: string | null = this.network.browsing_device): Promise<WorkspaceSummary[]> {
    const runtime = target ? this.network.context(target).runtime : this.#local_runtime;
    const client = runtime.client;
    if (!client) throw new Error("Runtime 未连接");
    const result = await client.command({ type: "list_workspaces", payload: { lifecycle: "active" } });
    if (client !== runtime.client) throw new Error("Runtime 连接已变化，请重试");
    const projection = target ? this.network.context(target).projection : this.local_projection;
    projection.cacheWorkspaces(result.payload.workspaces);
    return result.payload.workspaces;
  }

  async listSessionPage(filter: "active" | "archived", offset: number, query?: string, target_device: string | null = this.network.browsing_device) {
    const runtime = target_device ? this.network.context(target_device).runtime : this.#local_runtime;
    const client = runtime.client;
    if (!client || this.sidebar_connection.state !== "connected") throw new Error("Runtime 未连接");
    const result = await client.command({ type: "list_sessions", payload: { filter, offset, limit: 100, query: query ?? null } });
    if (client !== runtime.client) throw new Error("Runtime 连接已变化，请重试");
    return result.payload;
  }

  /** 分组页独立读取；连接与整份列表修订同时匹配才允许合并。 */
  async loadSessionGroup(workspace_id: WorkspaceId | null, filter: "active" | "archived", more = false): Promise<void> {
    const target = this.network.browsing_device;
    const runtime = target ? this.network.context(target).runtime : this.#local_runtime;
    const projection = this.sidebar_projection;
    const client = runtime.client;
    const key = sessionGroupKey(workspace_id, filter);
    if (!client || this.sidebar_connection.state !== "connected" || projection.listLoadState(key).status === "loading") return;
    const current = projection.sessionGroup(workspace_id, filter);
    if (more && current?.next_offset == null) return;
    const offset = more ? current!.next_offset! : 0;
    const limit = more ? SIDEBAR_PAGE_SIZE : projection.group_limits.get(key) ?? SIDEBAR_PAGE_SIZE;
    const revision = projection.list_revision;
    const loading_state = { status: "loading", error: null } as const;
    projection.setListLoadState(key, loading_state);
    try {
      const group = workspace_id === null ? { type: "unbound" as const } : { type: "workspace" as const, workspace_id };
      const result = await client.command({ type: "list_sessions", payload: { group, filter, offset, limit, query: null } });
      if (this.#disposed || client !== runtime.client || target !== this.network.browsing_device) return;
      projection.appendSessionGroup({ group, filter, sessions: result.payload.sessions, next_offset: result.payload.has_more ? offset + result.payload.sessions.length : null }, offset, revision);
      if (projection.listLoadState(key) === loading_state) projection.setListLoadState(key, { status: "idle", error: null });
    } catch {
      if (client === runtime.client && target === this.network.browsing_device && revision === projection.list_revision && projection.listLoadState(key) === loading_state) {
        projection.setListLoadState(key, { status: "error", error: "加载失败" });
      }
    } finally {
      if (projection.listLoadState(key) === loading_state) projection.setListLoadState(key, { status: "idle", error: null });
    }
  }

  async loadMoreWorkspaces(): Promise<void> {
    const target = this.network.browsing_device;
    const runtime = target ? this.network.context(target).runtime : this.#local_runtime;
    const projection = this.sidebar_projection;
    const client = runtime.client;
    const offset = projection.application?.workspaces_next_offset;
    if (!client || this.sidebar_connection.state !== "connected" || offset == null || projection.listLoadState("workspaces").status === "loading") return;
    const revision = projection.list_revision;
    const loading_state = { status: "loading", error: null } as const;
    projection.setListLoadState("workspaces", loading_state);
    try {
      const result = await client.command({ type: "list_workspaces", payload: { offset, limit: SIDEBAR_PAGE_SIZE, lifecycle: "active" } });
      if (this.#disposed || client !== runtime.client || target !== this.network.browsing_device) return;
      projection.appendWorkspacePage(result.payload.workspaces, offset, result.payload.has_more ? offset + result.payload.workspaces.length : null, revision);
      if (projection.listLoadState("workspaces") === loading_state) projection.setListLoadState("workspaces", { status: "idle", error: null });
    } catch {
      if (client === runtime.client && target === this.network.browsing_device && revision === projection.list_revision && projection.listLoadState("workspaces") === loading_state) {
        projection.setListLoadState("workspaces", { status: "error", error: "加载失败" });
      }
    } finally {
      if (projection.listLoadState("workspaces") === loading_state) projection.setListLoadState("workspaces", { status: "idle", error: null });
    }
  }

  async listSkills(workspace_id?: WorkspaceId | null): Promise<SkillManagementSnapshot> {
    const client = this.#runtime.client;
    if (!client || this.connection.state !== "connected") throw new Error("Runtime 未连接");
    const result = await client.command({ type: "list_skills", payload: { include_plugins: true, ...(workspace_id ? { workspace_id } : {}) } });
    if (client !== this.#runtime.client || this.connection.state !== "connected") throw new Error("Runtime 连接已变化，请重试");
    return result.payload.snapshot;
  }

  async listMcpServerOptions(request: ListMcpServerOptionsRequest): Promise<readonly McpServerOptionSnapshot[]> {
    const client = this.#runtime.client;
    if (!client || this.connection.state !== "connected") throw new Error("Runtime 未连接");
    const result = await client.command({ type: "list_mcp_server_options", payload: request });
    if (client !== this.#runtime.client || this.connection.state !== "connected") throw new Error("Runtime 连接已变化，请重试");
    return result.payload.servers;
  }

  async submitSessionCommand(session_id: SessionId, command: SessionCommand): Promise<boolean> {
    if (!this.projection.application?.capabilities.session_commands) {
      this.interaction_error = "当前 Runtime 不支持会话控制指令";
      return false;
    }
    return this.#run_interaction.submitSessionCommand(session_id, command);
  }

  async setSessionModel(session_id: SessionId, model_selection: ModelSelection | null): Promise<boolean> {
    const client = this.runtime_client;
    const succeeded = await this.#session_management.setSessionModel(session_id, model_selection);
    if (succeeded && client === this.runtime_client && this.files.desktop && !this.projection.application?.model_settings.management) {
      runInAction(() => this.new_session_drafts.applyDefaults(
        this.new_session_drafts.default_approval_mode,
        model_selection,
      ));
      this.#schedulePreferencesSave();
    }
    return succeeded;
  }

  setNewSessionDraftModel(key: NewSessionDraftKey, model_selection: ModelSelection | null): void {
    this.new_session_drafts.updateModel(key, model_selection);
    if (!this.files.desktop || this.projection.application?.model_settings.management) return;
    this.new_session_drafts.applyDefaults(
      this.new_session_drafts.default_approval_mode,
      model_selection,
    );
    this.#schedulePreferencesSave();
  }

  async setSessionVariant(session_id: SessionId, variant: AgentVariant): Promise<boolean> {
    return this.#session_management.setSessionVariant(session_id, variant);
  }

  async setSessionApprovalMode(session_id: SessionId, approval_mode: ApprovalMode): Promise<boolean> {
    const succeeded = await this.#session_management.setSessionApprovalMode(session_id, approval_mode);
    if (succeeded && this.files.desktop) {
      runInAction(() => this.new_session_drafts.applyDefaults(
        approval_mode,
        this.new_session_drafts.default_model_selection,
      ));
      this.#schedulePreferencesSave();
    }
    return succeeded;
  }

  setNewSessionDraftApprovalMode(key: NewSessionDraftKey, approval_mode: ApprovalMode): void {
    this.new_session_drafts.updateApprovalMode(key, approval_mode);
    if (!this.files.desktop) return;
    this.new_session_drafts.applyDefaults(
      approval_mode,
      this.new_session_drafts.default_model_selection,
    );
    this.#schedulePreferencesSave();
  }

  async renameSession(
    session_id: SessionId,
    title: string,
    device: string | null = this.navigation.target_device,
  ): Promise<boolean> {
    return this.#sessionManagementFor(device).renameSession(session_id, title);
  }

  isSessionPinned(session: { session_id: string; is_pinned: boolean }, device: string | null): boolean {
    return this.local_files.desktop ? this.pins.has(session.session_id, device) : session.is_pinned;
  }

  async retryPinImport(): Promise<void> {
    if (this.local_files.desktop && this.#preferences_ready && this.local_runtime_client) {
      await this.pins.importLegacy(this.local_runtime_client, this.target_options.target_kind !== "remote");
    }
  }

  async removePin(pin: DesktopPin): Promise<void> { await this.pins.set(pin, false); }

  async setSessionPinned(session_id: SessionId, is_pinned: boolean, device: string | null = this.navigation.target_device): Promise<boolean> {
    if (!this.local_files.desktop) return this.#session_management.setSessionPinned(session_id, is_pinned);
    if (!this.#preferences_ready || !this.pins.value.imported) return false;
    const projection = device ? this.network.contexts.get(device)?.projection : this.local_projection;
    const session = projection?.sessionSummary(session_id);
    if (!session) return false;
    return this.pins.set(pinReference(session, device, this.deviceLabel(device)), is_pinned);
  }

  async setMessageFeedback(
    session_id: SessionId,
    message_id: MessageId,
    feedback: MessageFeedback | null,
  ): Promise<boolean> {
    return this.#session_management.setMessageFeedback(session_id, message_id, feedback);
  }

  async archiveSession(
    session_id: SessionId,
    device: string | null = this.navigation.target_device,
  ): Promise<boolean> {
    const archived = await this.#sessionManagementFor(device).archiveSession(session_id);
    if (archived && this.local_files.desktop && this.pins.has(session_id, device)) {
      const existing = this.pins.value.items.find(
        (item) => item.device === device && item.session_id === session_id,
      );
      if (existing) void this.pins.set(existing, false);
    }
    return archived;
  }

  async prioritizeQueuedInput(session_id: SessionId, input_id: InputId, revision: number): Promise<void> {
    await this.#run_interaction.prioritizeQueuedInput(session_id, input_id, revision);
  }

  async interveneQueuedInput(session_id: SessionId, input_id: InputId): Promise<void> {
    await this.#run_interaction.interveneQueuedInput(session_id, input_id);
  }

  async confirmIntervention(session_id: SessionId, automatic = false): Promise<void> {
    await this.#run_interaction.confirmIntervention(session_id, automatic);
  }

  async cancelQueuedInput(session_id: SessionId, input_id: InputId): Promise<void> {
    await this.#run_interaction.cancelQueuedInput(session_id, input_id);
  }

  async resumeQueuedInput(session_id: SessionId, input_id: InputId, revision: number): Promise<void> {
    await this.#run_interaction.resumeQueuedInput(session_id, input_id, revision);
  }

  async resumeAllQueuedInputs(session_id: SessionId, revision: number): Promise<void> {
    await this.#run_interaction.resumeAllQueuedInputs(session_id, revision);
  }

  async interruptRun(session_id: SessionId, run_id: RunId): Promise<void> {
    await this.#run_interaction.interruptRun(session_id, run_id);
  }

  async clearWorkPlan(session_id: SessionId, expected_revision: number): Promise<boolean> {
    return this.#run_interaction.clearWorkPlan(session_id, expected_revision);
  }

  async stopGoal(session_id: SessionId, goal_id: GoalId, expected_generation: number): Promise<boolean> {
    return this.#run_interaction.stopGoal(session_id, goal_id, expected_generation);
  }

  async resumeGoal(
    session_id: SessionId,
    goal_id: GoalId,
    expected_generation: number,
    input_id: InputId | null = null,
  ): Promise<boolean> {
    return this.#run_interaction.resumeGoal(session_id, goal_id, expected_generation, input_id);
  }

  async clearGoal(session_id: SessionId, goal_id: GoalId, expected_generation: number): Promise<boolean> {
    return this.#run_interaction.clearGoal(session_id, goal_id, expected_generation);
  }

  async setSessionReasoningEffort(session_id: SessionId, effort: import("@ez-assistant/protocol").ReasoningEffortKey | null): Promise<boolean> {
    return this.#run_interaction.setSessionReasoningEffort(session_id, effort);
  }

  async decideApproval(session_id: SessionId, approval_id: ApprovalId, decision: ApprovalDecision): Promise<void> {
    await this.#run_interaction.decideApproval(session_id, approval_id, decision);
  }

  async rejectApprovalAndStopRun(
    session_id: SessionId,
    approval_id: ApprovalId,
    queue_revision: number,
  ): Promise<void> {
    await this.#run_interaction.rejectApprovalAndStopRun(session_id, approval_id, queue_revision);
  }

  async restoreSession(
    session_id: SessionId,
    device: string | null = this.navigation.target_device,
  ): Promise<void> {
    await this.#sessionManagementFor(device).restoreSession(session_id);
  }

  async loadPreviousConversationPage(
    session_id: SessionId,
    child_task_id: ChildTaskId | null = null,
  ): Promise<boolean> {
    if (!this.#runtime.client) return false;
    return this.#runtime.readConversation((query, signal) =>
      this.#loadPreviousConversationPage(session_id, child_task_id, query, signal));
  }

  async #loadPreviousConversationPage(
    session_id: SessionId,
    child_task_id: ChildTaskId | null,
    query: RuntimeReadQuery,
    signal: AbortSignal,
  ): Promise<boolean> {
    const location = { session_id, child_task_id };
    const history = this.#conversationHistoryForLocation(location);
    const request = history?.previous_request;
    const pending = request && this.#previous_page_reads.get(request);
    if (pending) {
      const client = this.#runtime.client;
      const projection = this.projection;
      const loaded = await pending;
      signal.throwIfAborted();
      if (this.#runtime.client !== client || this.projection !== projection) return false;
      const current = this.#conversationHistoryForLocation(location);
      if (loaded || current?.load_error || current?.generation !== history.generation) return loaded;
      // 被取代的定位可能取消了自己发出的翻页；新意图从已保存的边界接续。
    }
    signal.throwIfAborted();
    const read = this.#readPreviousConversationPage(session_id, child_task_id, query, signal);
    const active_request = this.#conversationHistoryForLocation(location)?.previous_request;
    if (active_request && !this.#previous_page_reads.has(active_request)) this.#previous_page_reads.set(active_request, read);
    return read;
  }

  async #readPreviousConversationPage(
    session_id: SessionId,
    child_task_id: ChildTaskId | null,
    query: RuntimeReadQuery,
    signal: AbortSignal,
  ): Promise<boolean> {
    const client = this.#runtime.client;
    if (!client) return false;
    const currentHistory = () => this.#conversationHistoryForLocation({ session_id, child_task_id });
    const history = currentHistory();
    if (!history) return false;
    const began = runInAction(() => child_task_id
      ? this.projection.beginLoadingPreviousChild(session_id, child_task_id)
      : this.projection.beginLoadingPrevious(session_id));
    if (!began) return false;
    const projection = this.projection;
    const pending = currentHistory()?.previous_request;
    const is_current = () => this.#runtime.client === client && this.projection === projection
      && currentHistory()?.previous_request === pending
      && currentHistory()?.generation === history.generation
      && currentHistory()?.previous_cursor === history.previous_cursor
      && (currentHistory()?.items[0]?.message_id ?? null) === pending?.first_id;
    try {
      const result = await query({
        type: "list_conversation_page",
        payload: { owner: history.owner, cursor: history.previous_cursor },
      });
      signal.throwIfAborted();
      if (!is_current()) return false;
      const page = result.payload.snapshot.value;
      if (page.owner.type !== history.owner.type || page.owner.session_id !== session_id
        || (page.owner.type === "child_task" && page.owner.child_task_id !== child_task_id)
        || page.generation !== history.generation) {
        throw new RuntimeClientError("snapshot_stale", "历史已更新，请重新加载。");
      }
      if (page.items.length === 0 || page.previous_cursor === history.previous_cursor
        || page.has_more !== (page.previous_cursor !== null)) {
        throw new RuntimeClientError("protocol_mismatch", "历史分页未能向前推进，请重试。");
      }
      return runInAction(() => child_task_id
        ? projection.applyPreviousChildConversationPage(session_id, child_task_id, result.payload.snapshot)
        : projection.applyPreviousConversationPage(session_id, result.payload.snapshot));
    } catch (error: unknown) {
      // 连接或选择失效时只收回自己的 loading，不能覆盖新读取的错误或数据。
      const cancelled = error instanceof DOMException && error.name === "AbortError";
      const message = cancelled ? null : error instanceof RuntimeClientError
        ? error.code === "snapshot_busy" ? "历史正在更新，请重试。" : error.message
        : "历史加载失败，请重试。";
      const stored = child_task_id
        ? projection.child_conversation_histories.get(childKey(session_id, child_task_id))
        : projection.conversation_histories.get(session_id);
      if (stored?.previous_request === pending) {
        runInAction(() => child_task_id
          ? projection.failLoadingPreviousChild(session_id, child_task_id, is_current() ? message : null)
          : projection.failLoadingPrevious(session_id, is_current() ? message : null));
      }
      return false;
    }
  }

  async getToolDetail(
    owner: ConversationOwner,
    message_id: MessageId,
    call_id: ToolCallId,
  ): Promise<ToolDetailSnapshot> {
    if (!this.#runtime.client) {
      throw new RuntimeClientError("runtime_unavailable", "Runtime 当前不可用。");
    }
    const result = await this.#runtime.client.command({
      type: "get_tool_detail",
      payload: { owner, message_id, call_id },
    });
    return result.payload.snapshot.value;
  }

  async locateConversationRun(session_id: SessionId, run_id: RunId): Promise<boolean> {
    return this.#readConversationLocation(async (query, signal) => {
      const result = await query({
        type: "get_conversation_page_around_run",
        payload: { session_id, run_id, turn_limit: 1 },
      });
      const message_id = result.payload.anchor_message_id;
      const loaded = await this.#fillConversationLocation(
        { session_id, child_task_id: null, anchor_message_id: message_id, scroll_offset: null },
        query, signal, result.payload.snapshot.value.generation,
      );
      if (loaded) {
        signal.throwIfAborted();
        runInAction(() => this.navigation.requestConversationAnchor(message_id));
      }
      return loaded;
    });
  }

  /** 用已核实的用户标记补齐连续正文，由视图在同一 owner 和代次内滚动。 */
  async locateConversationUser(
    owner: ConversationOwner,
    generation: number,
    message_id: MessageId,
    on_error: (message: string) => void,
  ): Promise<boolean> {
    const { session_id } = owner;
    const child_task_id = owner.type === "child_task" ? owner.child_task_id : null;
    const location = { session_id, child_task_id, anchor_message_id: message_id, scroll_offset: null };
    const is_selected = () => this.navigation.selected_session_id === session_id
      && this.navigation.selected_child_task_id === child_task_id;
    return this.#readConversationLocation(async (query, signal) => {
      if (!is_selected() || this.#conversationHistoryForLocation(location)?.generation !== generation) return false;
      if (!await this.#fillConversationLocation(location, query, signal, generation)) {
        on_error(this.#conversationHistoryForLocation(location)?.load_error ?? "历史加载失败，请重试。");
        return false;
      }
      signal.throwIfAborted();
      return is_selected() && Boolean(this.#conversationHistoryForLocation(location)?.items.some(
        item => item.type === "user" && item.message_id === message_id,
      ));
    }, error => on_error(error instanceof RuntimeClientError && error.code === "message_not_found"
      ? "这条消息已不可用" : displayError(error)));
  }

  /** 仅补齐当前阅读锚点，不改变导航或业务事件水位。 */
  async restoreReadingAnchor(
    session_id: SessionId, child_task_id: ChildTaskId | null, message_id: MessageId,
  ): Promise<boolean | "missing"> {
    if (this.navigation.selected_session_id !== session_id
      || this.navigation.selected_child_task_id !== child_task_id) return false;
    let missing = false;
    const loaded = await this.#loadConversationLocation(
      { session_id, child_task_id, anchor_message_id: message_id, scroll_offset: null },
      undefined,
      error => {
        missing = error instanceof RuntimeClientError && error.code === "message_not_found";
        if (!missing) this.showInteractionError(conversationSourceError(error));
      },
    );
    if (!missing || this.navigation.selected_session_id !== session_id
      || this.navigation.selected_child_task_id !== child_task_id) return loaded;
    runInAction(() => { this.session_notice = { session_id, tone: "neutral", message: "原位置已不可用" }; });
    return "missing";
  }

  cancelConversationLocation(): void {
    this.#conversation_location_read?.abort(new DOMException("Conversation location changed", "AbortError"));
  }

  async #readConversationLocation(
    operation: (query: RuntimeReadQuery, signal: AbortSignal) => Promise<boolean>,
    on_error: (error: unknown) => void = error => this.showInteractionError(conversationSourceError(error)),
  ): Promise<boolean> {
    this.cancelConversationLocation();
    const controller = new AbortController();
    this.#conversation_location_read = controller;
    const client = this.#runtime.client;
    try {
      return await this.#runtime.readConversation(async (query, signal) => {
        const guard: RuntimeReadQuery = async (command) => {
          const result = await query(command);
          if (this.#runtime.client !== client) throw new DOMException("Runtime connection changed", "AbortError");
          return result;
        };
        return operation(guard, signal);
      }, controller.signal);
    } catch (error: unknown) {
      if (this.#conversation_location_read === controller && !controller.signal.aborted
        && client === this.#runtime.client && !(error instanceof DOMException && error.name === "AbortError")) {
        runInAction(() => on_error(error));
      }
      return false;
    } finally {
      if (this.#conversation_location_read === controller) this.#conversation_location_read = null;
    }
  }

  async #loadConversationLocation(
    location: ConversationLocation, expected_generation?: number, on_error?: (error: unknown) => void,
  ): Promise<boolean> {
    const device = location.target_device === undefined ? this.navigation.target_device : location.target_device;
    if (device && !this.#runtime.client) await this.network.ensureConnected(device);
    if (this.navigation.target_device !== device) return false;
    return this.#readConversationLocation((query, signal) =>
      this.#fillConversationLocation(location, query, signal, expected_generation), on_error);
  }

  async #fillConversationLocation(
    location: ConversationLocation,
    query: RuntimeReadQuery,
    signal: AbortSignal,
    expected_generation?: number,
  ): Promise<boolean> {
    const { session_id, child_task_id, anchor_message_id } = location;
    const owner: ConversationOwner = child_task_id
      ? { type: "child_task", session_id, child_task_id } : { type: "main_session", session_id };
    let history = this.#conversationHistoryForLocation(location);
    const has_anchor = () => Boolean(history?.items.some(item => item.message_id === anchor_message_id));
    if (anchor_message_id && !has_anchor() && expected_generation === undefined) {
      // 校验已失效的锚点，避免为了找不到的消息读完整份历史。
      const result = await query({
        type: "get_conversation_page_around_message",
        payload: { owner, message_id: anchor_message_id, turn_limit: 1 },
      }).catch((error: unknown) => {
        if (error instanceof RuntimeClientError && error.code === "invalid_request") {
          throw new RuntimeClientError("message_not_found", "来源消息已不可用。");
        }
        throw error;
      });
      if (result.payload.anchor_message_id !== anchor_message_id) {
        throw new RuntimeClientError("protocol_mismatch", "Runtime 返回了不匹配的消息锚点。");
      }
      expected_generation = result.payload.snapshot.value.generation;
      history = this.#conversationHistoryForLocation(location);
    }
    if (!history || (expected_generation !== undefined && history.generation !== expected_generation)) {
      // 首次进入或换代时以最新快照作为连续起点，不安装 around 查询返回的孤立页。
      if (child_task_id) {
        const result = await query({ type: "get_child_task_view", payload: { session_id, child_task_id } });
        signal.throwIfAborted();
        const task = result.payload.snapshot.value.task.task;
        if (task.session_id !== session_id || task.child_task_id !== child_task_id) {
          throw new RuntimeClientError("protocol_mismatch", "Runtime 返回了归属不匹配的子任务快照。");
        }
        this.projection.applyChildTaskSnapshot(result.payload.snapshot);
      } else {
        const result = await query({ type: "get_session_view", payload: { session_id } });
        signal.throwIfAborted();
        if (result.payload.snapshot.value.session.session_id !== session_id) {
          throw new RuntimeClientError("protocol_mismatch", "Runtime 返回了归属不匹配的会话快照。");
        }
        this.projection.applySessionSnapshot(result.payload.snapshot);
      }
      history = this.#conversationHistoryForLocation(location);
    }
    if (!history) throw new RuntimeClientError("conversation_unavailable", "来源会话暂时无法读取。");
    const generation = expected_generation ?? history.generation;
    const visited = new Set<string>();
    for (;;) {
      signal.throwIfAborted();
      if (history.generation !== generation) throw new RuntimeClientError("snapshot_stale", "来源会话已更新。");
      if (!anchor_message_id || has_anchor()) return true;
      const cursor = history.previous_cursor;
      if (!history.has_more || !cursor) throw new RuntimeClientError("message_not_found", "来源消息已不可用。");
      if (visited.has(cursor)) throw new RuntimeClientError("protocol_mismatch", "历史分页未能向前推进。");
      visited.add(cursor);
      const loaded = await this.#loadPreviousConversationPage(session_id, child_task_id, query, signal);
      signal.throwIfAborted();
      history = this.#conversationHistoryForLocation(location);
      if (!loaded || !history) return false;
    }
  }

  #conversationHistoryForLocation({ session_id, child_task_id }: Pick<ConversationLocation, "session_id" | "child_task_id">) {
    return child_task_id
      ? this.projection.child_conversation_histories.get(childKey(session_id, child_task_id))
      : this.projection.conversation_histories.get(session_id);
  }

  async getSystemContext(session_id: SessionId): Promise<SystemContextSnapshot> {
    if (!this.#runtime.client) {
      throw new RuntimeClientError("runtime_unavailable", "Runtime 当前不可用。");
    }
    const result = await this.#runtime.client.command({
      type: "get_system_context",
      payload: { session_id },
    });
    return result.payload.snapshot;
  }

  async getAgentShellSettings(): Promise<AgentShellSettings> {
    const client = this.#runtime.client;
    if (!client) throw new RuntimeClientError("runtime_unavailable", "Runtime 当前不可用。");
    const result = await client.command({ type: "get_agent_shell_settings", payload: {} });
    if (client !== this.#runtime.client) throw new RuntimeClientError("runtime_unavailable", "Runtime 连接已切换。");
    return result.payload;
  }

  async reloadSelectedConversation(): Promise<void> {
    const session_id = this.navigation.selected_session_id;
    if (session_id) {
      await this.#runtime.loadSession(session_id);
    }
  }

  dispose(): void {
    if (this.#disposed) return;
    this.#flush_view_state();
    this.#disposed = true;
    this.assistants.dispose();
    this.cancelConversationLocation();
    this.conversation_navigation.dispose();
    this.#history_edit_selection_disposer();
    this.history_edit.dispose();
    this.#pending_notifications_disposer();
    this.pending_notifications.dispose();
    this.#activity_inbox_read_disposer();
    this.activity_inbox.dispose();
    this.#feedback_disposer();
    this.#device_navigation_disposer();
    this.#feedback_navigator_disposer();
    this.feedback.dispose();
    this.feedback_center.dispose();
    this.notifications.dispose();
    this.#resource_snapshot_disposer();
    window.removeEventListener("scroll", this.#save_view_state, true);
    window.removeEventListener("pointerup", this.#save_view_state);
    window.removeEventListener("wheel", this.#save_view_state, true);
    window.removeEventListener("keyup", this.#save_view_state);
    window.removeEventListener("blur", this.#flush_view_state);
    window.removeEventListener("pagehide", this.#flush_view_state);
    window.removeEventListener("pagehide", this.local_resource_workspace.disconnectTerminals);
    this.transient_focus.clear();
    this.#resource_scope_disposer();
    this.sidebar_order.dispose();
    this.plugin_operations.dispose();
    this.pins.dispose();
    this.local_resource_workspace.dispose();
    this.local_files.dispose();
    this.finishDirectorySelection(null);
    this.network.dispose();
    this.#local_runtime.dispose();
    this.device_gateway.dispose();
    this.settings.mcp.dispose();
    this.desktop_lifecycle.dispose();
    this.#runtime_state_disposer();
    this.#provider_defaults_disposer();
    for (const draft of this.local_new_session_drafts.clear()) {
      void releaseDraftSelections(draft, this.local_files);
    }
    if (this.#preferences_save_timer !== null) {
      window.clearTimeout(this.#preferences_save_timer);
      this.#preferences_save_timer = null;
    }
    if (this.#title_notice_timer !== null) {
      window.clearTimeout(this.#title_notice_timer);
      this.#title_notice_timer = null;
    }
  }

  #schedulePreferencesSave(): void {
    if (!this.#preferences_ready || this.#disposed || this.resource_workspace.shutting_down) return;
    if (this.#preferences_save_timer !== null) window.clearTimeout(this.#preferences_save_timer);
    this.#preferences_save_timer = window.setTimeout(() => {
      this.#preferences_save_timer = null;
      this.#flush_view_state();
    }, 300);
  }

  async flushPreferences(pins?: DesktopPins): Promise<void> {
    if (this.pins.busy && !pins) return this.#preferences_pending;
    if (pins && (!this.#preferences_ready || this.#disposed)) throw new Error("本机偏好尚不可保存。");
    if (this.#preferences_save_timer !== null) window.clearTimeout(this.#preferences_save_timer);
    this.#preferences_save_timer = null;
    if (!this.#preferences_ready || this.#disposed || this.local_resource_workspace.shutting_down) return this.#preferences_pending;
    try {
      const preferences = {
        left_sidebar_open: this.navigation.left_sidebar_open,
        right_sidebar_open: this.navigation.right_sidebar_open,
        left_sidebar_width: this.navigation.left_sidebar_width,
        right_sidebar_width: this.navigation.right_sidebar_width,
        pane_order: "chat-first" as const,
        expanded_workspace_ids: [...this.navigation.expanded_workspaces],
        close_behavior: this.desktop_lifecycle.close_behavior,
        default_approval_mode: this.local_files.desktop
          ? this.local_new_session_drafts.default_approval_mode
          : "auto" as const,
        last_model_selection: this.local_files.desktop
          ? this.local_new_session_drafts.default_model_selection
          : null,
        resource_workspace: null,
        assistant_view: this.assistants.preference,
        desktop_workspace: this.local_files.desktop ? this.captureDesktopWorkspace(pins) : undefined,
      };
      if (!this.local_files.desktop) {
        await saveDesktopPreferences(preferences, this.target_options.target_address);
        return;
      }
      const serialized = JSON.stringify(preferences);
      // 同一个 staging 文件只允许串行写入，后提交的快照不能被旧任务覆盖。
      const pending = this.#preferences_pending.catch(() => undefined).then(async () => {
        if (serialized === this.#last_saved_preferences) return;
        await saveDesktopPreferences(preferences, this.target_options.target_address);
        this.#last_saved_preferences = serialized;
      });
      this.#preferences_pending = pending;
      await pending;
    } catch (failure) {
      runInAction(() => { this.interaction_error = `桌面状态保存失败：${displayError(failure)}`; });
      throw failure;
    }
  }

  #discardUnavailableDefaultModel(): void {
    if (!this.local_files.desktop || !this.#preferences_ready) return;
    const application = this.local_projection.application;
    const selection = this.local_new_session_drafts.default_model_selection;
    if (!application || !selection || application.providers.some(
      (provider) => provider.provider_instance_id === selection.provider_instance_id && (provider.source ?? 'local') === selection.source,
    )) return;
    runInAction(() => {
      this.local_new_session_drafts.discardUnavailableDefaultModel(selection);
      this.interaction_error = "上次使用的模型所属服务商已删除，已改用默认模型。";
    });
    this.#schedulePreferencesSave();
  }

  async #loadNewSessionDraftSkills(key: NewSessionDraftKey): Promise<void> {
    const runtime = this.#runtime;
    const connection = this.connection;
    const drafts = this.new_session_drafts;
    const client = runtime.client;
    const instance_id = connection.instance_id;
    const draft = drafts.get(key);
    if (!client || !draft || !drafts.beginSkillLoad(key)) return;
    const request = {};
    this.#draft_skill_requests.set(key, request);
    try {
      const result = await client.command({
        type: "list_skills",
        payload: { include_plugins: true, ...(draft.workspace_id ? { workspace_id: draft.workspace_id } : {}) },
      });
      runInAction(() => {
        if (client === runtime.client && instance_id === connection.instance_id
          && this.#draft_skill_requests.get(key) === request
          && drafts.get(key)?.workspace_id === draft.workspace_id)
          drafts.applySkillOptions(key, result.payload.snapshot.skills);
      });
    } catch {
      runInAction(() => {
        if (client === runtime.client && instance_id === connection.instance_id
          && this.#draft_skill_requests.get(key) === request
          && drafts.get(key)?.workspace_id === draft.workspace_id)
          drafts.failSkillLoad(key);
      });
    }
  }

  async #verifyNewSessionDraftMcp(key: NewSessionDraftKey): Promise<void> {
    const runtime = this.#runtime;
    const connection = this.connection;
    const drafts = this.new_session_drafts;
    const client = runtime.client;
    const instance_id = connection.instance_id;
    const draft = drafts.get(key);
    if (!client || !draft?.selected_mcp) return;
    const request = {};
    const server_key = draft.selected_mcp.server_key;
    this.#draft_mcp_requests.set(key, request);
    try {
      const available = await this.listMcpServerOptions({
        context: { type: "new_session", payload: { workspace_id: draft.workspace_id ?? undefined } },
        variant: draft.variant,
      });
      runInAction(() => {
        if (client === runtime.client && instance_id === connection.instance_id
          && this.#draft_mcp_requests.get(key) === request
          && drafts.get(key)?.workspace_id === draft.workspace_id) {
          drafts.setSelectedMcpAvailability(
            key, server_key, available.some((server) => server.server_key === server_key),
          );
        }
      });
    } catch {
      // 查询失败保留未验证标签；发送前仍重新校验，不能信任旧工作空间缓存。
    }
  }
}

function materializationManifest(draft: NewSessionDraft, override_text?: string): SessionMaterializationManifest {
  return {
    idempotency_key: createOperationId("new-session"),
    ...(draft.workspace_id ? { workspace_id: draft.workspace_id } : {}),
    ...(draft.model_selection ? { model_selection: draft.model_selection } : {}),
    ...(draft.reasoning_effort ? { reasoning_effort: draft.reasoning_effort } : {}),
    variant: draft.variant,
    approval_mode: draft.approval_mode,
    message: override_text ?? draft.text,
    mode: draft.goal_armed ? "start_goal" : "normal",
    attachments: draft.attachments.map((attachment) => ({
      selection_key: attachment.selection_id,
      original_name: attachment.original_name,
      size_bytes: attachment.size_bytes,
    })),
    quotes: [...draft.quotes],
    ...(draft.selected_skill_name ? { skill_name: draft.selected_skill_name } : {}),
    ...(draft.selected_agent ? { custom_agent: draft.selected_agent } : {}),
    ...(draft.selected_mcp ? { mcp_server_key: draft.selected_mcp.server_key } : {}),
  };
}

async function releaseDraftSelections(draft: NewSessionDraft, files: ClientResources): Promise<void> {
  await Promise.allSettled(
    draft.attachments.map((attachment) => files.releaseAttachmentSelection(attachment.selection_id)),
  );
}

function createOperationId(prefix: string): string {
  return typeof crypto.randomUUID === "function"
    ? `${prefix}-${crypto.randomUUID()}`
    : `${prefix}-${Date.now()}-${Math.random().toString(16).slice(2)}`;
}

function displayError(error: unknown): string {
  return error instanceof Error ? error.message : "无法连接本地 Runtime。";
}

/** 将来源导航错误转换成用户可行动的提示，同时保留未知 Runtime 错误详情。 */
function conversationSourceError(error: unknown): string {
  if (error instanceof RuntimeClientError) {
    if (error.code === "snapshot_stale") {
      return "来源会话已更新，请重新搜索后再打开。";
    }
    if (error.code === "session_not_found" || error.code === "child_task_not_found") {
      return "来源会话已不存在，当前页面已保留。";
    }
  }
  return displayError(error);
}

const EPHEMERAL_SIDE_CHATS_STORAGE_KEY = "moki:ephemeral-side-chats:v1";

function readStoredEphemeralSideChats(): SessionId[] {
  try {
    if (typeof window === "undefined" || !window.localStorage) return [];
    const raw = window.localStorage.getItem(EPHEMERAL_SIDE_CHATS_STORAGE_KEY);
    if (!raw) return [];
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed)
      ? parsed.filter((value): value is SessionId => typeof value === "string" && value.length > 0)
      : [];
  } catch {
    return [];
  }
}

function writeStoredEphemeralSideChats(ids: readonly SessionId[]): void {
  try {
    if (typeof window === "undefined" || !window.localStorage) return;
    if (ids.length === 0) window.localStorage.removeItem(EPHEMERAL_SIDE_CHATS_STORAGE_KEY);
    else window.localStorage.setItem(EPHEMERAL_SIDE_CHATS_STORAGE_KEY, JSON.stringify(ids));
  } catch {
    // 隐私模式或测试环境无持久化存储时静默忽略。
  }
}
