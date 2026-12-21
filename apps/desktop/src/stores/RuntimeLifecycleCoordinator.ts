import { refreshRuntimeConnection } from "../native-bridge/runtimeConnection";
import { reaction, runInAction } from "mobx";
import type {
  ChildTaskId,
  ConversationOwner,
  ConversationPage,
  GetApplicationSnapshotRequest,
  GetApplicationSnapshotResult,
  GetChildTaskViewResult,
  GetSessionViewResult,
  RuntimeCommand,
  RuntimeCommandResult,
  RuntimeEvent,
  RuntimeEventEnvelope,
  RuntimeErrorInfo,
  SessionId,
  SubmitInputResult,
} from "@ez-assistant/protocol";
import {
  bootstrapRuntime,
  type RuntimeBootstrap,
  type RuntimeBootstrapFailure,
} from "../native-bridge/runtimeBootstrap";
import { RuntimeClient, RuntimeClientError } from "../runtime-client/RuntimeClient";
import type { ConnectionStore } from "./ConnectionStore";
import type { LiveExecutionStore } from "./LiveExecutionStore";
import type { NavigationStore } from "./NavigationStore";
import { sameConversationOwner } from "./ConversationNavigationStore";
import type { ConversationHistoryProjection, RuntimeProjectionStore } from "./RuntimeProjectionStore";
import { SIDEBAR_PAGE_SIZE, sessionGroupKey } from "./RuntimeProjectionStore";
import { childKey } from "./liveExecutionProjection";
import { workspaceForDraftKey } from "./NewSessionDraftStore";

const MAX_AUTOMATIC_RECONNECTS = 3;
const SNAPSHOT_BUDGET_MS = 15_000;
const SNAPSHOT_RETRY_DELAYS = [250, 750] as const;
const MAX_SNAPSHOT_EVENTS = 2048;
const MAX_SNAPSHOT_EVENT_BYTES = 2 * 1024 * 1024;

type ReadQueryType = "get_workspace" | "get_application_snapshot" | "get_session_view" | "get_child_task_view" | "get_session"
  | "list_conversation_page" | "get_conversation_page_around_message" | "get_conversation_page_around_run"
  | "list_conversation_navigation" | "get_conversation_message_preview";
export type RuntimeReadQuery = <TType extends ReadQueryType>(
  command: Extract<RuntimeCommand, { readonly type: TType }>,
) => Promise<Extract<RuntimeCommandResult, { readonly type: TType }>>;

type SnapshotOwner = Readonly<{ session_id: SessionId; child_task_id: ChildTaskId | null }>;
type SnapshotRead = {
  controller: AbortController;
  client: RuntimeClient;
  owner: SnapshotOwner | null;
  promise: Promise<unknown>;
  refresh_pending: boolean;
  events: RuntimeEventEnvelope[];
  event_bytes: number;
  overflow: boolean;
};

type RuntimeLifecycleDependencies = Readonly<{
  connection: ConnectionStore;
  target_device?: string;
  create_client?: () => Promise<RuntimeClient>;
  on_event?: (event: RuntimeEventEnvelope) => void;
  require_selected_target?: boolean;
  live_execution: LiveExecutionStore;
  navigation: NavigationStore;
  projection: RuntimeProjectionStore;
  report_interaction_error: (message: string) => void;
  refresh_device_gateway: () => void;
  mark_device_gateway_stale: () => void;
  on_title_generation_finished: (
    session_id: SessionId,
    trigger: "automatic" | "manual",
    outcome: "succeeded" | "failed" | "cancelled",
    error: RuntimeErrorInfo | null | undefined,
  ) => void;
}>;

/** Owns Runtime transport, snapshot/event synchronization, and reconnect timers. */
export class RuntimeLifecycleCoordinator {
  #selected_bootstrap: RuntimeBootstrap | undefined;
  #client: RuntimeClient | null = null;
  #event_abort: AbortController | null = null;
  #connect_promise: Promise<void> | null = null;
  #refresh_timer: number | null = null;
  #refresh_application_pending = false;
  #refresh_session_ids = new Set<SessionId>();
  #watched_sessions = new Map<SessionId, number>();
  #reconnect_timer: number | null = null;
  #reconnect_attempt = 0;
  #disposed = false;
  #lifecycle_generation = 0;
  #snapshot_reads = new Map<string, SnapshotRead>();
  #list_mode_disposer: (() => void) | null = null;
  #selection_disposer: (() => void) | null = null;
  #rebase_application_pending = false;

  constructor(private readonly dependencies: RuntimeLifecycleDependencies) {
    this.#observeSelection();
  }

  /** 单个项目命令回执用于页外草稿，不改变侧栏页。 */
  applyWorkspaceSummary(workspace: import("@ez-assistant/protocol").WorkspaceSummary): void {
    this.dependencies.projection.cacheWorkspaces([workspace]);
  }

  get client(): RuntimeClient | null {
    return this.#client;
  }

  connect(bootstrap?: RuntimeBootstrap): Promise<void> {
    if (this.#disposed) {
      this.#disposed = false;
      this.#connect_promise = null;
      this.#observeSelection();
    }
    if (this.#connect_promise) {
      return this.#connect_promise;
    }
    this.#clearReconnectTimer();
    if (bootstrap) this.#selected_bootstrap = bootstrap;
    const generation = ++this.#lifecycle_generation;
    this.dependencies.connection.beginInitialConnection();
    const connect_promise = this.#establishConnection(false, generation, bootstrap).finally(() => {
      if (this.#connect_promise === connect_promise) {
        this.#connect_promise = null;
      }
    });
    this.#connect_promise = connect_promise;
    return connect_promise;
  }

  retryConnection(): void {
    this.#clearReconnectTimer();
    this.#reconnect_attempt = 0;
    this.dependencies.connection.beginReconnect();
    void this.#establishConnection(true, ++this.#lifecycle_generation);
  }

  prepareForNativeRuntimeMutation(kind: "stop" | "restart"): void {
    this.#cancelSnapshotReads();
    this.#lifecycle_generation += 1;
    this.#connect_promise = null;
    this.#event_abort?.abort();
    this.#event_abort = null;
    this.#client?.dispose();
    this.#client = null;
    this.#clearReconnectTimer();
    this.dependencies.connection.beginRuntimeMutation(kind);
    this.dependencies.projection.markStale();
    this.dependencies.mark_device_gateway_stale();
  }

  reconnectAfterNativeRuntimeMutation(bootstrap?: RuntimeBootstrap): Promise<void> {
    // 首页的空业务 Store 也会收到原生重启广播；没有用户选择时不得自动登录或初始化。
    if (!bootstrap && !this.#selected_bootstrap) return Promise.resolve();
    this.#reconnect_attempt = 0;
    return this.connect(this.#selected_bootstrap?.binding_id ? undefined : bootstrap);
  }

  /** 订阅额外并行展示的会话（如右侧栏 Side Chat），使其与主会话独立接收快照和实时更新。 */
  watchSession(session_id: SessionId): () => void {
    const count = this.#watched_sessions.get(session_id) ?? 0;
    this.#watched_sessions.set(session_id, count + 1);
    if (count === 0 && this.#client && this.dependencies.connection.state === "connected") {
      void this.loadSession(session_id);
    }
    let released = false;
    return () => {
      if (released) return;
      released = true;
      const current = this.#watched_sessions.get(session_id) ?? 0;
      if (current <= 1) {
        this.#watched_sessions.delete(session_id);
        this.#refresh_session_ids.delete(session_id);
        const key = this.#snapshotKey({ session_id, child_task_id: null });
        const read = this.#snapshot_reads.get(key);
        if (read?.owner && !this.#ownsSnapshot(read.owner)) {
          this.#cancelSnapshotRead(key, read);
        }
      } else {
        this.#watched_sessions.set(session_id, current - 1);
      }
    };
  }

  #ownsSelection(): boolean {
    return this.dependencies.navigation.target_device === (this.dependencies.target_device ?? null);
  }

  #observeSelection(): void {
    this.#list_mode_disposer ??= reaction(() => this.dependencies.navigation.list_mode, () => {
      if (this.dependencies.connection.state === "connected") void this.loadApplication();
    });
    this.#selection_disposer ??= reaction(
      () => [this.dependencies.navigation.target_device, this.dependencies.navigation.selected_session_id, this.dependencies.navigation.selected_child_task_id],
      () => {
        for (const [key, read] of this.#snapshot_reads) {
          if (read.owner && !this.#ownsSnapshot(read.owner)) this.#cancelSnapshotRead(key, read);
        }
      },
    );
  }

  #ownsSnapshot(owner: SnapshotOwner): boolean {
    const selected_owned = this.#ownsSelection()
      && this.dependencies.navigation.selected_session_id === owner.session_id
      && (owner.child_task_id === null || this.dependencies.navigation.selected_child_task_id === owner.child_task_id);
    if (selected_owned) return true;
    return owner.child_task_id === null && this.#watched_sessions.has(owner.session_id);
  }

  #cancelSnapshotRead(key: string, read: SnapshotRead): void {
    if (this.#snapshot_reads.get(key) !== read) return;
    this.#snapshot_reads.delete(key);
    read.events = [];
    if (read.owner) this.dependencies.projection.setConversationLoadState(read.owner.session_id, read.owner.child_task_id, { status: "idle", error: null });
    read.controller.abort(new DOMException("Snapshot selection changed", "AbortError"));
  }

  #cancelSnapshotReads(): void {
    for (const [key, read] of this.#snapshot_reads) this.#cancelSnapshotRead(key, read);
  }

  #snapshotKey(owner: SnapshotOwner | null): string {
    return owner ? JSON.stringify([owner.session_id, owner.child_task_id]) : "application";
  }

  /** 只读流程共用一次预算；取消覆盖 fetch、正文消费和退避，晚到 finally 不拥有新流程。 */
  #readSnapshot<T>(
    client: RuntimeClient,
    owner: SnapshotOwner | null,
    operation: (query: RuntimeReadQuery) => Promise<T>,
    apply: (value: T, events: readonly RuntimeEventEnvelope[]) => void,
  ): Promise<T> {
    const key = this.#snapshotKey(owner);
    const existing = this.#snapshot_reads.get(key);
    if (existing?.client === client) return existing.promise as Promise<T>;
    if (existing) this.#cancelSnapshotRead(key, existing);
    const read: SnapshotRead = { client, owner, controller: new AbortController(), promise: Promise.resolve(), refresh_pending: false, events: [], event_bytes: 0, overflow: false };
    this.#snapshot_reads.set(key, read);
    const current = () => !this.#disposed && this.#client === client && this.#snapshot_reads.get(key) === read
      && (!owner || this.#ownsSnapshot(owner));
    if (owner) this.dependencies.projection.setConversationLoadState(owner.session_id, owner.child_task_id, { status: "loading", error: null });
    const timeout = window.setTimeout(() => read.controller.abort(new RuntimeClientError("snapshot_timeout", "读取会话超时，请重试")), SNAPSHOT_BUDGET_MS);
    let succeeded = false;
    const query = boundedReadQuery(client, read.controller.signal);
    read.promise = (async () => {
      try {
        for (let attempt = 0; ; attempt++) {
          read.controller.signal.throwIfAborted();
          read.events = [];
          read.event_bytes = 0;
          read.overflow = false;
          try {
            const value = await waitForSnapshot(operation(query), read.controller.signal);
            if (!current()) throw new DOMException("Snapshot selection changed", "AbortError");
            if (read.overflow) throw new RuntimeClientError("snapshot_stale", "会话更新较多，请重试");
            runInAction(() => {
              apply(value, read.events);
              if (owner) this.dependencies.projection.setConversationLoadState(owner.session_id, owner.child_task_id, { status: "idle", error: null });
            });
            succeeded = true;
            return value;
          } catch (error) {
            if (read.controller.signal.aborted) throw read.controller.signal.reason;
            // busy 只重试当前查询；generation／事件换代才重新读取组合基线。
            // 同一具体查询的尝试次数在整个流程内累计，不能层层叠加。
            const stale = error instanceof RuntimeClientError && error.code === "snapshot_stale";
            if (!stale || attempt >= SNAPSHOT_RETRY_DELAYS.length) throw error;
          }
        }
      } catch (error) {
        if (current() && !(error instanceof DOMException && error.name === "AbortError") && owner) {
          runInAction(() => {
            const message = displayError(error);
            this.dependencies.projection.setConversationLoadState(owner.session_id, owner.child_task_id, { status: "error", error: message });
            if (error instanceof RuntimeClientError && ["authentication_required", "login_context_changed"].includes(error.code)) {
              this.dependencies.connection.markDisconnected(message, error.code);
            }
          });
        }
        throw error;
      } finally {
        window.clearTimeout(timeout);
        read.events = [];
        if (this.#snapshot_reads.get(key) === read) {
          this.#snapshot_reads.delete(key);
          if (succeeded && read.refresh_pending) {
            this.#scheduleRefresh(owner === null, owner ? [owner.session_id] : []);
          }
        }
      }
    })();
    return read.promise as Promise<T>;
  }

  /** 局部读取共用预算，保持全局事件水位和会话快照各自的安装边界。 */
  async readConversation<T>(
    operation: (query: RuntimeReadQuery, signal: AbortSignal) => Promise<T>,
    cancellation?: AbortSignal,
  ): Promise<T> {
    const client = this.client;
    if (!client) throw new RuntimeClientError("runtime_unavailable", "Runtime 当前不可用。");
    const controller = new AbortController();
    const signal = cancellation ? AbortSignal.any([controller.signal, cancellation]) : controller.signal;
    const { navigation } = this.dependencies;
    const stop = reaction(
      () => [navigation.target_device, navigation.selected_session_id, navigation.selected_child_task_id, navigation.selected_draft_key, navigation.conversation_history_index],
      () => controller.abort(new DOMException("Conversation selection changed", "AbortError")),
    );
    const timeout = window.setTimeout(() => controller.abort(new RuntimeClientError("snapshot_timeout", "读取历史超时，请重试。")), SNAPSHOT_BUDGET_MS);
    try {
      signal.throwIfAborted();
      return await operation(boundedReadQuery(client, signal), signal);
    } finally {
      stop();
      window.clearTimeout(timeout);
    }
  }

  async selectInitialSession(): Promise<void> {
    if (!this.#ownsSelection()) return;
    if (this.dependencies.target_device) {
      const selected = this.dependencies.navigation.selected_session_id;
      if (selected) await this.loadSession(selected);
      return;
    }
    const { navigation, projection } = this.dependencies;
    const application = projection.application;
    if (!application) {
      return;
    }
    const draft_key = navigation.selected_draft_key;
    const draft_workspace_id = draft_key ? workspaceForDraftKey(draft_key) : null;
    let draft_workspace = projection.workspaceSummary(draft_workspace_id);
    if (draft_workspace_id && !draft_workspace && this.#client) {
      const client = this.#client;
      try {
        const result = await client.command({ type: "get_workspace", payload: { workspace_id: draft_workspace_id } });
        if (client !== this.#client || navigation.selected_draft_key !== draft_key) return;
        projection.cacheWorkspaces([result.payload.workspace]);
        draft_workspace = result.payload.workspace;
      } catch {
        // 页外项目查询失败保留草稿；首次发送仍由 Host 校验项目可用性。
      }
    }
    const draft_is_available = draft_key === "unbound" || Boolean(draft_workspace_id && draft_workspace?.lifecycle !== "removed");
    if (draft_key && draft_is_available) {
      if (!navigation.workspace_expansion_initialized) {
        for (const workspace of application.workspaces) {
          navigation.ensureWorkspaceExpanded(workspace.workspace_id);
        }
      }
      return;
    }
    const current_id = navigation.selected_session_id;
    // 已选择的会话可以在未加载页，重连不以侧栏是否包含它来改选。
    const first = application.workspaces.flatMap(workspace =>
      this.dependencies.projection.sessionGroup(workspace.workspace_id, "active")?.sessions ?? [])[0]
      ?? this.dependencies.projection.sessionGroup(null, "active")?.sessions[0];
    const session_id = current_id ?? first?.session_id ?? null;
    navigation.selectSession(session_id, false);
    if (!navigation.workspace_expansion_initialized) {
      for (const workspace of application.workspaces) {
        navigation.ensureWorkspaceExpanded(workspace.workspace_id);
      }
    }
    if (session_id) {
      await this.loadSession(session_id);
    }
    for (const watched_id of this.#watched_sessions.keys()) {
      if (watched_id !== session_id) {
        void this.loadSession(watched_id);
      }
    }
  }

  async loadApplication(rebase_event_sequence = false): Promise<void> {
    const client = this.#client;
    if (!client) return;
    this.#rebase_application_pending ||= rebase_event_sequence;
    try {
      await this.#readSnapshot(client, null, (query) => this.#getApplication(query), (result, events) => {
        if (result.workspace) this.applyWorkspaceSummary(result.workspace);
        if (this.#rebase_application_pending) {
          const future = applicationEventsAfter(result.snapshot.observed_sequence, events);
          this.dependencies.projection.applyApplicationSnapshot(result.snapshot);
          this.#rebase_application_pending = false;
          for (const event of future) this.#applyEvent(event);
        } else this.dependencies.projection.refreshApplicationSnapshot(result.snapshot);
      });
    } catch (error) {
      if (!this.#disposed && this.#client === client && !(error instanceof DOMException && error.name === "AbortError")) {
        runInAction(() => this.dependencies.report_interaction_error(displayError(error)));
        if (this.#rebase_application_pending) {
          this.#cancelSnapshotReads();
          this.#event_abort?.abort();
          client.dispose();
          this.#client = null;
          runInAction(() => this.dependencies.connection.markDisconnected(displayError(error), error instanceof RuntimeClientError ? error.code : "transport_error"));
        }
      }
    }
  }

  async loadSession(session_id: SessionId): Promise<void> {
    const client = this.#client;
    const owner = { session_id, child_task_id: null };
    if (!client || !this.#ownsSnapshot(owner)) return;
    try {
      await this.#readSnapshot(client, owner,
        async (query) => {
          const result = await query({ type: "get_session_view", payload: { session_id } });
          const snapshot = result.payload.snapshot;
          const conversation = await bridgeLatestPage(query, snapshot.value.conversation,
            this.dependencies.projection.conversation_histories.get(session_id));
          const workspace_id = snapshot.value.session.workspace_id;
          const workspace = workspace_id && !this.dependencies.projection.application?.workspaces.some(item => item.workspace_id === workspace_id)
            ? (await query({ type: "get_workspace", payload: { workspace_id } }).catch(() => null))?.payload.workspace : undefined;
          return { ...result, workspace, payload: { snapshot: { ...snapshot, value: { ...snapshot.value, conversation } } } };
        },
        (result, events) => {
          if (result.workspace) this.dependencies.projection.cacheWorkspaces([result.workspace]);
          const snapshot = result.payload.snapshot.value;
          if (snapshot.session.session_id !== session_id || snapshot.conversation.owner.type !== "main_session"
            || snapshot.conversation.owner.session_id !== session_id) {
            throw new RuntimeClientError("protocol_mismatch", "Runtime 返回了归属不匹配的会话快照。");
          }
          this.#applySessionResult(result.payload, events);
        },
      );
      const child_task_id = this.dependencies.navigation.selected_session_id === session_id
        ? this.dependencies.navigation.selected_child_task_id
        : null;
      if (child_task_id && this.#ownsSnapshot(owner)) await this.loadChildTask(session_id, child_task_id);
    } catch {
      // 所属读取流程已发布可重试错误；选择取消只结束等待。
    }
  }

  /** 回执仅为当前正文所有者提供已保存消息，不推进 SSE 水位或替换会话快照。 */
  applyInputReceipt(session_id: SessionId, result: SubmitInputResult): void {
    const is_selected = this.#ownsSelection() && this.dependencies.navigation.selected_session_id === session_id;
    const is_watched = this.#watched_sessions.has(session_id);
    if ((!is_selected || this.dependencies.navigation.selected_child_task_id) && !is_watched) return;
    if (!this.dependencies.projection.applyInputReceipt(session_id, result)) return;
    if (result.run && this.dependencies.projection.input_receipts.get(session_id)?.some(receipt => receipt.run.run_id === result.run?.run_id)) {
      this.dependencies.live_execution.seedInputRun(result.run);
    }
    if (is_selected && result.user_message) this.dependencies.navigation.requestConversationAnchor(result.user_message.message_id, true);
  }

  async loadChildTask(session_id: SessionId, child_task_id: ChildTaskId): Promise<void> {
    const client = this.#client;
    const owner = { session_id, child_task_id };
    if (!client || !this.#ownsSnapshot(owner)) return;
    const parent_generation = this.dependencies.projection.conversationGeneration(session_id);
    try {
      await this.#readSnapshot(client, owner,
        async (query) => {
          const result = await query({ type: "get_child_task_view", payload: owner });
          const snapshot = result.payload.snapshot;
          const conversation = await bridgeLatestPage(query, snapshot.value.conversation,
            this.dependencies.projection.child_conversation_histories.get(childKey(session_id, child_task_id)));
          return { ...result, payload: { snapshot: { ...snapshot, value: { ...snapshot.value, conversation } } } };
        },
        (result, events) => {
          if (parent_generation !== this.dependencies.projection.conversationGeneration(session_id)) return;
          const snapshot = result.payload.snapshot.value;
          if (snapshot.task.task.session_id !== session_id || snapshot.task.task.child_task_id !== child_task_id
            || snapshot.conversation.owner.type !== "child_task" || snapshot.conversation.owner.session_id !== session_id
            || snapshot.conversation.owner.child_task_id !== child_task_id) {
            throw new RuntimeClientError("protocol_mismatch", "Runtime 返回了归属不匹配的子任务快照。");
          }
          this.#applyChildTaskResult(result.payload, events);
        },
      );
    } catch {
      // 单次正文读取失败不改变 Host 连接状态。
    }
  }

  dispose(): void {
    this.#cancelSnapshotReads();
    this.#list_mode_disposer?.();
    this.#list_mode_disposer = null;
    this.#selection_disposer?.();
    this.#selection_disposer = null;
    this.#disposed = true;
    this.#lifecycle_generation += 1;
    this.#connect_promise = null;
    this.#event_abort?.abort();
    this.#event_abort = null;
    this.#client?.dispose();
    this.#client = null;
    this.#clearReconnectTimer();
    if (this.#refresh_timer !== null) {
      window.clearTimeout(this.#refresh_timer);
      this.#refresh_timer = null;
    }
    this.#refresh_application_pending = false;
    this.#refresh_session_ids.clear();
    this.#watched_sessions.clear();
    this.dependencies.live_execution.dispose();
  }

  async #establishConnection(
    is_reconnect: boolean,
    generation: number,
    prepared_bootstrap?: RuntimeBootstrap,
  ): Promise<void> {
    if (!this.#isActiveGeneration(generation)) {
      return;
    }
    if (is_reconnect) {
      this.dependencies.connection.beginReconnect();
    }
    try {
      const client = this.dependencies.create_client
        ? await this.dependencies.create_client()
        : await this.#createLocalClient(prepared_bootstrap);
      if (!this.#isActiveGeneration(generation)) { client.dispose(); return; }
      if (this.dependencies.target_device) {
        // 代理流没有目标 Host epoch；每次重建独立清空水位并获取该设备的新快照。
        this.dependencies.projection.resetForInstance();
        this.dependencies.live_execution.clear();
      }
      if (
        this.dependencies.connection.instance_id
        && this.dependencies.connection.instance_id !== client.instance_id
      ) {
        this.dependencies.projection.resetForInstance();
        if (this.#ownsSelection()) this.dependencies.navigation.clearConversationLocations();
        this.dependencies.live_execution.clear();
      }
      this.#cancelSnapshotReads();
      this.#event_abort?.abort();
      this.#client?.dispose();
      this.#client = client;
      this.#rebase_application_pending = false;
      try {
        await client.waitUntilReady((health) => {
          if (this.#isActiveGeneration(generation) && this.#client === client) this.dependencies.connection.markStartup(health);
        });
      } catch (error) {
        const failure = normalizeFailure(error);
        if (["authentication_required", "login_context_changed", "component_mismatch", "center_protocol_incompatible"].includes(failure.code) || error instanceof TypeError) throw error;
        // 初始化失败只由用户显式重试，不能让通用断线重连反复执行初始化。
        throw new RuntimeClientError("runtime_startup_failed", failure.message);
      }
      if (!this.#isActiveGeneration(generation) || this.#client !== client) { client.dispose(); return; }
      const event_abort = new AbortController();
      this.#event_abort = event_abort;
      const buffered_events: RuntimeEventEnvelope[] = [];
      let buffered_bytes = 0;
      let snapshot_loaded = false;
      let buffer_overflow = false;
      const stream = await client.connectEvents(
        {
          onEvent: (event) => {
            if (!this.#isActiveGeneration(generation) || this.#client !== client) return;
            if (!snapshot_loaded) {
              if (!buffer_overflow) {
                const bytes = new TextEncoder().encode(JSON.stringify(event)).byteLength;
                if (buffered_events.length < MAX_SNAPSHOT_EVENTS && buffered_bytes + bytes <= MAX_SNAPSHOT_EVENT_BYTES) {
                  buffered_events.push(event);
                  buffered_bytes += bytes;
                } else { buffer_overflow = true; buffered_events.length = 0; }
              }
            } else {
              this.#applyEvent(event);
            }
          },
          onCenterStatus: (available) => {
            if (this.#isActiveGeneration(generation) && this.#client === client) this.dependencies.connection.setCenterAvailability(available);
          },
          onDeviceGatewayEvent: () => { if (this.#isActiveGeneration(generation) && this.#client === client) this.dependencies.refresh_device_gateway(); },
          onGap: () => {
            if (this.#isActiveGeneration(generation) && this.#client === client) {
              if (snapshot_loaded) this.#handleStreamGap();
              else buffer_overflow = true;
            }
          },
        },
        event_abort.signal,
      );
      if (!this.#isActiveGeneration(generation) || this.#client !== client) { event_abort.abort(); client.dispose(); return; }
      let stream_closed = false;
      void stream.closed.then(() => { stream_closed = true; }, () => { stream_closed = true; });
      const application = await this.#readSnapshot(client, null, async (query) => {
        buffered_events.length = 0;
        buffered_bytes = 0;
        buffer_overflow = false;
        const result = await this.#getApplication(query);
        if (buffer_overflow) throw new RuntimeClientError("snapshot_stale", "事件同步积压，请重试");
        applicationEventsAfter(result.snapshot.observed_sequence, buffered_events);
        return result;
      }, () => {});
      if (stream_closed) throw new Error("事件连接已中断。");
      if (buffer_overflow) throw new Error("事件同步积压，请重新连接。");
      if (!this.#isActiveGeneration(generation) || this.#client !== client) { event_abort.abort(); client.dispose(); return; }
      runInAction(() => {
        // 企业用户 Runtime 可在同一 Host 内重新装配，Host instance_id 不能代表事件代际。
        // 新订阅的基线就绪后清理旧 owner 水位和易失运行态，避免拒收序号重新开始的快照。
        // 保留导航和草稿；详情随后从本次连接重新读取。
        this.dependencies.projection.resetForInstance();
        this.dependencies.live_execution.clear();
        this.dependencies.projection.applyApplicationSnapshot(application.snapshot);
        if (application.workspace) this.applyWorkspaceSummary(application.workspace);
      });
      snapshot_loaded = true;
      for (const event of applicationEventsAfter(application.snapshot.observed_sequence, buffered_events)) this.#applyEvent(event);
      runInAction(() => {
        this.dependencies.connection.markConnected(
          client.instance_id,
          client.capabilities,
          client.address,
        );
        this.#reconnect_attempt = 0;
      });
      this.dependencies.refresh_device_gateway();
      await this.selectInitialSession();
      void stream.closed.then(
        () => this.#handleStreamClosed(event_abort),
        () => this.#handleStreamClosed(event_abort),
      );
    } catch (error: unknown) {
      if (!this.#isActiveGeneration(generation)) {
        return;
      }
      this.#event_abort?.abort();
      this.#client?.dispose();
      this.#client = null;
      const failure = normalizeFailure(error);
      runInAction(() => {
        if (failure.code === "component_mismatch") {
          this.dependencies.connection.markComponentMismatch(failure.message, failure.code);
        } else {
          this.dependencies.connection.markDisconnected(failure.message, failure.code);
        }
        if (this.dependencies.target_device) { this.dependencies.projection.resetForInstance(); this.dependencies.live_execution.clear(); }
        this.dependencies.projection.markStale();
        this.dependencies.mark_device_gateway_stale();
      });
      this.#scheduleReconnect();
    }
  }

  async #createLocalClient(prepared_bootstrap?: RuntimeBootstrap): Promise<RuntimeClient> {
    const selected = this.#selected_bootstrap;
    if (!selected && this.dependencies.require_selected_target) throw new RuntimeClientError("authentication_required", "请在 Runtime 连接设置中选择目标并登录。");
    const bootstrap = prepared_bootstrap ?? await (selected?.binding_id ? refreshRuntimeConnection(selected) : bootstrapRuntime());
    // Cookie 可能被另一标签页替换；新身份必须由应用入口重建整棵 Store。
    if (this.#client && (this.#client.login_context ?? null) !== (bootstrap.login_context ?? null)) {
      throw new RuntimeClientError("login_context_changed", "登录账号已变化，正在重新确认身份。");
    }
    const client = new RuntimeClient(bootstrap, (code) => {
      if (this.#client !== client) return;
      runInAction(() => {
        this.dependencies.connection.markDisconnected("登录状态已变化，请重新确认身份。", code);
        this.dependencies.projection.resetForInstance();
        this.dependencies.navigation.clearConversationLocations();
        this.dependencies.live_execution.clear();
      });
    });
    return client;
  }


  async #getApplication(query: RuntimeReadQuery): Promise<GetApplicationSnapshotResult & { workspace?: import("@ez-assistant/protocol").WorkspaceSummary }> {
    // 普通刷新、gap 和同实例重连都一次读取已加载前缀，排序与事件水位来自同一快照。
    const previous = this.dependencies.projection.application;
    const navigation = this.dependencies.navigation;
    const filter = navigation.list_mode;
    const groups = [
      ...(navigation.workspace_section_open ? previous?.workspaces.filter(workspace =>
        navigation.expanded_workspaces.has(workspace.workspace_id)).map(workspace => workspace.workspace_id) ?? [] : []),
      ...(navigation.unbound_section_open ? [null] : []),
    ];
    const request: GetApplicationSnapshotRequest = previous ? {
      workspaces_limit: Math.max(SIDEBAR_PAGE_SIZE, previous.workspaces_next_offset ?? previous.workspaces.length),
      session_groups: groups.map(workspace_id => ({
        group: workspace_id === null ? { type: "unbound" } : { type: "workspace", workspace_id },
        filter,
        limit: this.dependencies.projection.group_limits.get(sessionGroupKey(workspace_id, filter)) ?? SIDEBAR_PAGE_SIZE,
      })),
    } : {};
    const result = await query({ type: "get_application_snapshot", payload: request });
    const draft_key = navigation.selected_draft_key;
    const workspace_id = draft_key ? workspaceForDraftKey(draft_key) : null;
    const workspace = workspace_id && !result.payload.snapshot.value.workspaces.some(item => item.workspace_id === workspace_id)
      ? (await query({ type: "get_workspace", payload: { workspace_id } }).catch(() => null))?.payload.workspace : undefined;
    return { ...result.payload, workspace };
  }

  #applySessionResult(result: GetSessionViewResult, events: readonly RuntimeEventEnvelope[] = []): void {
    const future = events.filter((event) => event.sequence > result.snapshot.observed_sequence);
    assertSnapshotGeneration(result.snapshot.value.conversation.owner, result.snapshot.value.conversation.generation, future);
    if (this.dependencies.projection.applySessionSnapshot(result.snapshot)) {
      this.dependencies.live_execution.rebaseSession(result.snapshot.value, result.snapshot.observed_at_ms, result.snapshot.observed_sequence, future);
      for (const receipt of this.dependencies.projection.input_receipts.get(result.snapshot.value.session.session_id) ?? []) {
        this.dependencies.live_execution.seedInputRun(receipt.run);
      }
    }
  }

  #applyChildTaskResult(result: GetChildTaskViewResult, events: readonly RuntimeEventEnvelope[] = []): void {
    const future = events.filter((event) => event.sequence > result.snapshot.observed_sequence);
    assertSnapshotGeneration(result.snapshot.value.conversation.owner, result.snapshot.value.conversation.generation, future);
    if (this.dependencies.projection.applyChildTaskSnapshot(result.snapshot)) {
      this.dependencies.live_execution.rebaseChildTask(result.snapshot.value, result.snapshot.observed_at_ms, future);
    }
  }

  #bufferSnapshotEvent(envelope: RuntimeEventEnvelope, application_only = false): void {
    let bytes: number | undefined;
    for (const read of this.#snapshot_reads.values()) {
      if (read.overflow || (application_only ? read.owner !== null : !read.owner || !snapshotEventMatches(envelope.event, read.owner))) continue;
      bytes ??= new TextEncoder().encode(JSON.stringify(envelope)).byteLength;
      if (read.events.length >= MAX_SNAPSHOT_EVENTS || read.event_bytes + bytes > MAX_SNAPSHOT_EVENT_BYTES) {
        read.overflow = true;
        read.events = [];
      } else {
        read.event_bytes += bytes;
        read.events.push(envelope);
      }
    }
  }

  #eventIsInOwnerSnapshot({ event, sequence }: RuntimeEventEnvelope): boolean {
    const projection = this.dependencies.projection;
    if (event.type === "child_task_event") {
      return ["created", "started", "finished"].includes(event.event.type)
        && sequence <= Math.max(projection.sessionSnapshotSequence(event.session_id), projection.childSnapshotSequence(event.session_id, event.child_task_id));
    }
    if (event.type === "step_committed" || event.type === "conversation_committed") {
      return sequence <= (event.owner.type === "main_session" ? projection.sessionSnapshotSequence(event.owner.session_id)
        : projection.childSnapshotSequence(event.owner.session_id, event.owner.child_task_id));
    }
    return "run_id" in event && "session_id" in event && sequence <= projection.sessionSnapshotSequence(event.session_id);
  }

  #applyEvent(envelope: RuntimeEventEnvelope): void {
    if (this.#rebase_application_pending) {
      this.#bufferSnapshotEvent(envelope, true);
      return;
    }
    const accepted = this.dependencies.projection.acceptEvent(envelope);
    if (accepted === "ignored") {
      return;
    }
    if (accepted === "gap") {
      this.#handleStreamGap();
      return;
    }
    this.#bufferSnapshotEvent(envelope);
    if (!this.#eventIsInOwnerSnapshot(envelope)) this.dependencies.live_execution.buffer(envelope);
    this.dependencies.on_event?.(envelope);
    const event = envelope.event;
    if (event.type === "workspace_changed") this.dependencies.projection.invalidateWorkspace(event.workspace_id);
    if ((event.type === "conversation_committed" || event.type === "step_committed") && event.owner.type === "main_session") {
      this.dependencies.projection.noteConversationGeneration(event.owner.session_id, event.generation);
    }
    if (event.type === 'message_cards_changed') this.dependencies.projection.invalidateMessageCards(false);
    if (event.type === 'plugin_catalog_changed' || event.type === 'mcp_registry_changed' || event.type === 'config_changed') this.dependencies.projection.invalidateMessageCards(true);
    if (event.type === "session_title_generation_finished") {
      this.dependencies.on_title_generation_finished(
        event.session_id,
        event.trigger,
        event.outcome,
        event.error,
      );
    }
    if (event.type === "session_deleted") {
      this.#watched_sessions.delete(event.session_id);
      this.#refresh_session_ids.delete(event.session_id);
      const deleted_selection = this.#ownsSelection() && this.dependencies.navigation.selected_session_id === event.session_id;
      this.dependencies.navigation.clearConversationLocations(event.session_id, this.dependencies.target_device ?? null);
      if (deleted_selection) {
        this.dependencies.navigation.selectSession(null, false);
      }
      void this.loadApplication().then(() => deleted_selection ? this.selectInitialSession() : undefined);
      return;
    }
    if (
      event.type === "config_changed"
      || event.type === "mcp_registry_changed"
      || event.type === "skill_settings_changed"
      || event.type === "sidebar_order_changed"
      || event.type === "workspace_changed"
      || event.type === "session_created"
      || event.type === "session_changed"
      || event.type === "session_compaction_started"
      || event.type === "session_compaction_finished"
      || event.type === "session_title_generation_started"
      || event.type === "session_title_generation_finished"
      || event.type === "conversation_committed"
      || event.type === "run_started"
      || event.type === "run_finished"
      || (event.type === "child_task_event" && ["created", "started", "finished"].includes(event.event.type))
    ) {
      const session_id = sessionIdForRefresh(event);
      const selected = this.#ownsSelection() ? this.dependencies.navigation.selected_session_id : null;
      const targets = new Set<SessionId>();
      const global_shared = event.type === "config_changed" || event.type === "mcp_registry_changed"
        || event.type === "skill_settings_changed";
      const active_ids = [
        ...(selected ? [selected] : []),
        ...this.#watched_sessions.keys(),
      ];
      for (const candidate of active_ids) {
        if (
          global_shared
          || session_id === candidate
          || (event.type === "workspace_changed" && this.dependencies.projection.sessionSummary(candidate)?.workspace_id === event.workspace_id)
        ) {
          targets.add(candidate);
        }
      }
      this.#scheduleRefresh(true, [...targets]);
    } else {
      const refresh_session_id = sessionIdForRefresh(event);
      const selected = this.#ownsSelection() ? this.dependencies.navigation.selected_session_id : null;
      if (refresh_session_id && (refresh_session_id === selected || this.#watched_sessions.has(refresh_session_id))) {
        this.#scheduleRefresh(false, [refresh_session_id]);
      }
    }
  }

  #scheduleRefresh(include_application: boolean, session_ids: readonly SessionId[] = []): void {
    const application_read = this.#snapshot_reads.get("application");
    if (include_application && application_read) {
      application_read.refresh_pending = true;
      include_application = false;
    }
    const pending_sessions: SessionId[] = [];
    for (const session_id of session_ids) {
      const session_read = this.#snapshot_reads.get(this.#snapshotKey({ session_id, child_task_id: null }));
      if (session_read) {
        session_read.refresh_pending = true;
      } else {
        pending_sessions.push(session_id);
      }
    }
    this.#refresh_application_pending ||= include_application;
    for (const session_id of pending_sessions) {
      this.#refresh_session_ids.add(session_id);
    }
    if (this.#refresh_timer !== null || (!this.#refresh_application_pending && this.#refresh_session_ids.size === 0)) return;
    this.#refresh_timer = window.setTimeout(() => {
      this.#refresh_timer = null;
      const refresh_application = this.#refresh_application_pending;
      const refresh_sessions = [...this.#refresh_session_ids];
      this.#refresh_application_pending = false;
      this.#refresh_session_ids.clear();
      if (refresh_application) {
        void this.loadApplication();
      }
      const selected = this.#ownsSelection() ? this.dependencies.navigation.selected_session_id : null;
      for (const session_id of refresh_sessions) {
        if (session_id === selected || this.#watched_sessions.has(session_id)) {
          void this.loadSession(session_id);
        }
      }
    }, 80);
  }

  #handleStreamGap(): void {
    if (this.dependencies.target_device) { this.retryConnection(); return; }
    if (this.#rebase_application_pending) return;
    this.#rebase_application_pending = true;
    for (const read of this.#snapshot_reads.values()) { read.overflow = true; read.events = []; }
    this.dependencies.live_execution.invalidateForGap();
    this.dependencies.projection.markStale();
    this.dependencies.mark_device_gateway_stale();
    this.dependencies.refresh_device_gateway();
    void this.loadApplication(true);
    const session_id = this.#ownsSelection() ? this.dependencies.navigation.selected_session_id : null;
    if (session_id) {
      void this.loadSession(session_id);
    }
    for (const watched_id of this.#watched_sessions.keys()) {
      if (watched_id !== session_id) {
        void this.loadSession(watched_id);
      }
    }
  }

  #handleStreamClosed(owner: AbortController): void {
    if (this.#disposed || owner.signal.aborted || this.#event_abort !== owner) {
      return;
    }
    this.#cancelSnapshotReads();
    runInAction(() => {
      this.dependencies.connection.markDisconnected("Runtime 连接已中断，正在尝试恢复。");
      if (this.dependencies.target_device) { this.dependencies.projection.resetForInstance(); this.dependencies.live_execution.clear(); }
      this.dependencies.projection.markStale();
      this.dependencies.mark_device_gateway_stale();
    });
    this.#scheduleReconnect();
  }

  #scheduleReconnect(): void {
    if (
      this.#disposed
      || (this.#reconnect_attempt >= MAX_AUTOMATIC_RECONNECTS
        && !["connection_interrupted", "runtime_unavailable"].includes(this.dependencies.connection.last_error_code ?? ""))
      || this.dependencies.connection.state === "component_mismatch"
      || ["authentication_required", "login_context_changed", "runtime_initialization_failed", "storage_unavailable", "center_protocol_incompatible"].includes(this.dependencies.connection.last_error_code ?? "")
      || this.dependencies.connection.last_error_code === "runtime_startup_failed"
      || ["snapshot_busy", "snapshot_stale", "snapshot_timeout"].includes(this.dependencies.connection.last_error_code ?? "")
    ) {
      return;
    }
    const delay = Math.min(30_000, 500 * 2 ** this.#reconnect_attempt) + Math.round(Math.random() * 180);
    this.#reconnect_attempt = Math.min(this.#reconnect_attempt + 1, 6);
    this.#clearReconnectTimer();
    this.#reconnect_timer = window.setTimeout(() => {
      this.#reconnect_timer = null;
      void this.#establishConnection(true, this.#lifecycle_generation);
    }, delay);
  }

  #isActiveGeneration(generation: number): boolean {
    return !this.#disposed && generation === this.#lifecycle_generation;
  }

  #clearReconnectTimer(): void {
    if (this.#reconnect_timer !== null) {
      window.clearTimeout(this.#reconnect_timer);
      this.#reconnect_timer = null;
    }
  }
}

function boundedReadQuery(client: RuntimeClient, signal: AbortSignal): RuntimeReadQuery {
  const requests = new Map<string, number>();
  return async <TType extends ReadQueryType>(
    command: Extract<RuntimeCommand, { readonly type: TType }>,
  ): Promise<Extract<RuntimeCommandResult, { readonly type: TType }>> => {
    const key = JSON.stringify(command);
    for (;;) {
      signal.throwIfAborted();
      const count = requests.get(key) ?? 0;
      if (count > SNAPSHOT_RETRY_DELAYS.length) throw new RuntimeClientError("snapshot_stale", "会话更新较多，请重试");
      requests.set(key, count + 1);
      try {
        const result = await waitForSnapshot(client.command<TType>(command, { signal }), signal);
        signal.throwIfAborted();
        return result;
      } catch (error) {
        signal.throwIfAborted();
        if (!(error instanceof RuntimeClientError) || error.code !== "snapshot_busy") throw error;
        const delay = SNAPSHOT_RETRY_DELAYS[count];
        if (delay === undefined) throw new RuntimeClientError("snapshot_busy", "会话暂时繁忙，请重试");
        await snapshotDelay(delay, signal);
      }
    }
  };
}

/** 断线期间新增超过一页时，只沿可靠前页补到旧尾，确认接缝后再安装快照。 */
async function bridgeLatestPage(query: RuntimeReadQuery, latest: ConversationPage, current?: ConversationHistoryProjection): Promise<ConversationPage> {
  if (!current?.items.length || current.generation !== latest.generation || !sameConversationOwner(current.owner, latest.owner)) return latest;
  const tail = current.items.at(-1)?.message_id;
  if (latest.items.some(item => item.message_id === tail)) return latest;
  const known = new Set(current.items.map(item => item.message_id));
  const pages = [latest];
  const visited = new Set<string>();
  let page = latest;
  while (!page.items.some(item => known.has(item.message_id))) {
    const cursor = page.previous_cursor;
    if (!page.has_more || !cursor) return latest;
    if (visited.has(cursor)) throw new RuntimeClientError("protocol_mismatch", "历史分页未能向前推进。");
    visited.add(cursor);
    const result = await query({ type: "list_conversation_page", payload: { owner: latest.owner, cursor } });
    page = result.payload.snapshot.value;
    if (page.generation !== latest.generation || !sameConversationOwner(page.owner, latest.owner)) {
      throw new RuntimeClientError("snapshot_stale", "历史已更新，请重试。");
    }
    if (!page.items.length || page.previous_cursor === cursor || page.has_more !== (page.previous_cursor !== null)) {
      throw new RuntimeClientError("protocol_mismatch", "历史分页未能向前推进。");
    }
    pages.push(page);
  }
  return pages.length === 1 ? latest : {
    ...page, items: pages.reverse().flatMap(part => part.items),
  };
}

function waitForSnapshot<T>(operation: Promise<T>, signal: AbortSignal): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const cancel = () => reject(signal.reason);
    signal.addEventListener("abort", cancel, { once: true });
    if (signal.aborted) cancel();
    operation.then(resolve, reject).finally(() => signal.removeEventListener("abort", cancel));
  });
}

function snapshotEventMatches(event: RuntimeEvent, owner: SnapshotOwner): boolean {
  if (owner.child_task_id) {
    if (event.type === "child_task_event") return event.session_id === owner.session_id && event.child_task_id === owner.child_task_id;
    if (event.type === "conversation_committed" || event.type === "step_committed") return event.owner.type === "child_task"
      && event.owner.session_id === owner.session_id && event.owner.child_task_id === owner.child_task_id;
    if (event.type === "approval_requested") return event.approval.session_id === owner.session_id && event.approval.child_task_id === owner.child_task_id;
    return false;
  }
  if ("session_id" in event) return event.session_id === owner.session_id;
  if ("session" in event) return event.session.session_id === owner.session_id;
  if (event.type === "conversation_committed" || event.type === "step_committed") return event.owner.session_id === owner.session_id;
  return event.type === "approval_requested" && event.approval.session_id === owner.session_id;
}

function applicationEventsAfter(sequence: number, events: readonly RuntimeEventEnvelope[]): RuntimeEventEnvelope[] {
  const future: RuntimeEventEnvelope[] = [];
  for (const event of events) {
    if (event.sequence <= sequence) continue;
    if (event.sequence !== sequence + 1) throw new RuntimeClientError("snapshot_stale", "事件同步存在缺口，请重试");
    sequence = event.sequence;
    future.push(event);
  }
  return future;
}

function assertSnapshotGeneration(owner: ConversationOwner, generation: number, future: readonly RuntimeEventEnvelope[]): void {
  for (const { event } of future) {
    if ((event.type === "conversation_committed" || event.type === "step_committed") && event.generation !== generation
      && event.owner.session_id === owner.session_id && event.owner.type === owner.type
      && (event.owner.type !== "child_task" || (owner.type === "child_task" && event.owner.child_task_id === owner.child_task_id))) {
      throw new RuntimeClientError("snapshot_stale", "会话内容已变化，请重试");
    }
  }
}

function snapshotDelay(delay_ms: number, signal: AbortSignal): Promise<void> {
  return new Promise<void>((resolve, reject) => {
    const cancel = () => { window.clearTimeout(timer); reject(signal.reason); };
    const timer = window.setTimeout(() => { signal.removeEventListener("abort", cancel); resolve(); }, delay_ms);
    signal.addEventListener("abort", cancel, { once: true });
    if (signal.aborted) cancel();
  });
}

function normalizeFailure(error: unknown): RuntimeBootstrapFailure {
  if (typeof error === "object" && error !== null) {
    const candidate = error as Record<string, unknown>;
    if (typeof candidate.code === "string" && typeof candidate.message === "string") {
      return { code: candidate.code, message: candidate.message };
    }
  }
  return { code: "runtime_unavailable", message: displayError(error) };
}

function displayError(error: unknown): string {
  return error instanceof Error ? error.message : "无法连接当前 Runtime。";
}

function sessionIdForRefresh(event: RuntimeEvent): SessionId | null {
  switch (event.type) {
    case "conversation_committed":
    case "step_committed":
      return event.owner.session_id;
    case "child_task_event":
      return ["created", "started", "finished", "usage_updated"].includes(event.event.type) ? event.session_id : null;
    case "session_variant_changed":
    case "session_approval_mode_changed":
      return event.session.session_id;
    case "session_created":
      return event.session.session_id;
    case "session_changed":
      return event.session_id;
    case "approval_requested":
      return event.approval.session_id;
    case "queue_changed":
    case "session_compaction_started":
    case "session_compaction_finished":
    case "session_title_generation_started":
    case "session_title_generation_finished":
    case "work_plan_changed":
    case "goal_changed":
    case "permission_reloaded":
    case "approval_resolved":
    case "approval_cancelled":
    case "run_accepted":
    case "run_started":
    case "run_cancelling":
    case "step_started":
    case "usage_updated":
    case "run_finished":
      return event.session_id;
    default:
      return null;
  }
}
