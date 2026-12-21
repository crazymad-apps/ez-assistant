import { action, computed, makeObservable, observable } from "mobx";
import type { ChildTaskId, MessageId, SessionId, WorkspaceId } from "@ez-assistant/protocol";
import type { NewSessionDraftKey } from "./NewSessionDraftStore";

export type ConversationReadingPosition = Readonly<{
  following: boolean;
  top: number;
  anchor?: Readonly<{ message_id: string; offset: number }>;
}>;

export type ConversationLocation = Readonly<{
  target_device?: string | null;
  session_id: SessionId;
  child_task_id: ChildTaskId | null;
  anchor_message_id: MessageId | null;
  scroll_offset: number | null;
  reading?: ConversationReadingPosition;
  reading_generation?: number;
  reasoning?: Readonly<Record<string, ConversationReadingPosition>>;
}>;

export type WorkspacePaneOrder = "chat-first" | "workbench-first";

export type WorkspacePaneLayout = Readonly<{
  pane_order: WorkspacePaneOrder;
  main_pane_hidden: boolean;
}>;

const PANE_ORDER_STORAGE_KEY = "moki:pane-order-by-scope:v1";
const MAX_PERSISTED_PANE_SCOPES = 64;

export const LEFT_SIDEBAR_DEFAULT_WIDTH = 286;
export const LEFT_SIDEBAR_MIN_WIDTH = 220;
export const LEFT_SIDEBAR_MAX_WIDTH = 420;
export const RIGHT_SIDEBAR_DEFAULT_WIDTH = 380;
export const RIGHT_SIDEBAR_MIN_WIDTH = 320;
export const CONVERSATION_MIN_WIDTH = 500;
// 旧的像素偏好继续作为基准窗口下的宽度保存；实际右栏按剩余空间等比伸缩。
const RIGHT_SIDEBAR_REFERENCE_SPACE = 1280 - LEFT_SIDEBAR_DEFAULT_WIDTH;

export class NavigationStore {
  mode: "assistant" | "collaboration" = "collaboration";
  selected_assistant_id: string | null = null;
  target_device: string | null = null;
  selected_session_id: SessionId | null = null;
  selected_draft_key: NewSessionDraftKey | null = null;
  draft_visit_id = 0;
  selected_child_task_id: ChildTaskId | null = null;
  list_mode: "active" | "archived" = "active";
  left_sidebar_open = true;
  right_sidebar_open = true;
  /** 窄窗口无法并排展示资源栏时，按需以右侧覆盖层展开的状态；窗口变宽后自动收起。 */
  right_sidebar_overlay_open = false;
  /** 助理右侧栏的展开状态，与协作模式资源栏分开记忆；宽度与拖拽规则共用。 */
  assistant_panel_open = false;
  /** 按会话/草稿隔离的主对话与工作台分栏状态；避免在一个会话互换或隐藏主对话影响其他会话。 */
  readonly pane_layouts = observable.map<string, WorkspacePaneLayout>();
  left_sidebar_width = LEFT_SIDEBAR_DEFAULT_WIDTH;
  right_sidebar_width = RIGHT_SIDEBAR_DEFAULT_WIDTH;
  viewport_width = 1280;
  conversation_anchor_message_id: MessageId | null = null;
  conversation_anchor_follows_output = false;
  readonly conversation_history = observable.array<ConversationLocation>([], { deep: false });
  conversation_history_index = -1;
  workspace_section_open = true;
  unbound_section_open = true;
  workspace_expansion_initialized = false;
  readonly expanded_workspaces = observable.set<WorkspaceId>();

  constructor() {
    makeObservable(this, {
      mode: observable,
      selected_assistant_id: observable,
      target_device: observable,
      selected_session_id: observable,
      selected_draft_key: observable,
      draft_visit_id: observable,
      selected_child_task_id: observable,
      list_mode: observable,
      left_sidebar_open: observable,
      right_sidebar_open: observable,
      right_sidebar_overlay_open: observable,
      assistant_panel_open: observable,
      pane_layouts: observable,
      current_pane_scope: computed,
      pane_order: computed,
      main_pane_hidden: computed,
      left_sidebar_width: observable,
      right_sidebar_width: observable,
      viewport_width: observable,
      can_show_right_sidebar_inline: computed,
      right_sidebar_visible: computed,
      effective_left_sidebar_open: computed,
      effective_right_sidebar_open: computed,
      effective_main_pane_hidden: computed,
      effective_left_sidebar_width: computed,
      effective_right_sidebar_width: computed,
      left_sidebar_current_max_width: computed,
      right_sidebar_current_max_width: computed,
      conversation_anchor_message_id: observable,
      conversation_anchor_follows_output: observable,
      conversation_history_index: observable,
      can_go_back: computed,
      can_go_forward: computed,
      current_conversation_location: computed,
      workspace_section_open: observable,
      unbound_section_open: observable,
      setSectionOpen: action,
      workspace_expansion_initialized: observable,
      expanded_workspaces: observable,
      selectSession: action,
      selectDraft: action,
      openChildTask: action,
      closeChildTask: action,
      setListMode: action,
      toggleWorkspace: action,
      toggleLeftSidebar: action,
      toggleRightSidebar: action,
      openRightSidebar: action,
      closeRightSidebarOverlay: action,
      setPaneOrder: action,
      swapPaneOrder: action,
      setMainPaneHidden: action,
      toggleMainPaneHidden: action,
      clearPaneLayoutForSession: action,
      setSidebarWidth: action,
      resetSidebarWidth: action,
      resetSidebarLayout: action,
      setViewportWidth: action,
      requestConversationAnchor: action,
      consumeConversationAnchor: action,
      goBack: action,
      goForward: action,
      navigateTo: action,
      updateCurrentScrollOffset: action,
      updateReadingPosition: action,
      clearConversationLocations: action,
      ensureWorkspaceExpanded: action,
      applyPreferences: action,
    });
    this.#loadPersistedPaneOrders();
  }

  get current_pane_scope(): string {
    const device = this.target_device ?? "local";
    return this.selected_session_id
      ? `${device}:session:${this.selected_session_id}`
      : `${device}:draft:${this.selected_draft_key ?? "unbound"}`;
  }

  get pane_order(): WorkspacePaneOrder {
    return this.pane_layouts.get(this.current_pane_scope)?.pane_order ?? "chat-first";
  }

  get main_pane_hidden(): boolean {
    return this.pane_layouts.get(this.current_pane_scope)?.main_pane_hidden ?? false;
  }

  get can_go_back(): boolean {
    return this.conversation_history_index > 0;
  }

  get can_go_forward(): boolean {
    return this.conversation_history_index >= 0
      && this.conversation_history_index < this.conversation_history.length - 1;
  }

  get current_conversation_location(): ConversationLocation | null {
    return this.conversation_history[this.conversation_history_index] ?? null;
  }

  get can_show_right_sidebar_inline(): boolean {
    const left_width = this.left_sidebar_open ? this.left_sidebar_width : 0;
    return this.viewport_width - left_width >= CONVERSATION_MIN_WIDTH + RIGHT_SIDEBAR_MIN_WIDTH;
  }

  get right_sidebar_visible(): boolean {
    return this.effective_right_sidebar_open
      || (!this.can_show_right_sidebar_inline && this.right_sidebar_overlay_open);
  }

  get effective_left_sidebar_open(): boolean {
    return this.#effectiveSidebarLayout().left_open;
  }

  get effective_right_sidebar_open(): boolean {
    return this.#effectiveSidebarLayout().right_open;
  }

  get effective_main_pane_hidden(): boolean {
    return this.#effectiveSidebarLayout().main_hidden;
  }

  get effective_left_sidebar_width(): number {
    return this.#effectiveSidebarLayout().left_width;
  }

  get effective_right_sidebar_width(): number {
    return this.#effectiveSidebarLayout().right_width;
  }

  get left_sidebar_current_max_width(): number {
    return Math.max(
      LEFT_SIDEBAR_MIN_WIDTH,
      this.left_sidebar_width,
      Math.min(LEFT_SIDEBAR_MAX_WIDTH, this.viewport_width - CONVERSATION_MIN_WIDTH),
    );
  }

  get right_sidebar_current_max_width(): number {
    const other_width = this.effective_left_sidebar_open ? this.effective_left_sidebar_width : 0;
    return Math.max(
      RIGHT_SIDEBAR_MIN_WIDTH,
      this.viewport_width - other_width - CONVERSATION_MIN_WIDTH,
    );
  }

  selectSession(session_id: SessionId | null, record_history = true, target_device = this.target_device): void {
    if (session_id && record_history) {
      this.navigateTo({
        session_id,
        target_device,
        child_task_id: null,
        anchor_message_id: null,
        scroll_offset: null,
      });
      return;
    }
    if (session_id && this.conversation_history.length === 0) {
      this.conversation_history.push({
        session_id,
        target_device,
        child_task_id: null,
        anchor_message_id: null,
        scroll_offset: null,
      });
      this.conversation_history_index = 0;
    }
    this.target_device = target_device;
    this.selected_session_id = session_id;
    this.selected_draft_key = null;
    this.selected_child_task_id = null;
    this.conversation_anchor_message_id = null;
    this.#updatePaneLayout(this.current_pane_scope, { main_pane_hidden: false });
  }

  /** 选择一个纯客户端草稿；它不进入 Session 导航历史，也不伪造 Conversation location。 */
  selectDraft(
    key: NewSessionDraftKey,
    target_device = this.target_device,
    bump_visit = true,
  ): void {
    this.target_device = target_device;
    this.selected_session_id = null;
    this.selected_draft_key = key;
    if (bump_visit) {
      this.draft_visit_id += 1;
    }
    this.selected_child_task_id = null;
    this.conversation_anchor_message_id = null;
    this.#updatePaneLayout(this.current_pane_scope, { main_pane_hidden: false });
  }

  openChildTask(child_task_id: ChildTaskId, record_history = true): void {
    if (this.selected_session_id && record_history) {
      this.navigateTo({
        session_id: this.selected_session_id,
        child_task_id,
        anchor_message_id: null,
        scroll_offset: null,
      });
      return;
    }
    this.selected_child_task_id = child_task_id;
    this.conversation_anchor_message_id = null;
  }

  closeChildTask(record_history = true): void {
    if (this.selected_session_id && record_history) {
      this.navigateTo({
        session_id: this.selected_session_id,
        child_task_id: null,
        anchor_message_id: null,
        scroll_offset: null,
      });
      return;
    }
    this.selected_child_task_id = null;
    this.conversation_anchor_message_id = null;
    this.#updatePaneLayout(this.current_pane_scope, { main_pane_hidden: false });
  }

  /**
   * 记录一次 UI 来源跳转。栈只保存可恢复的视图位置，不参与 Runtime 业务状态。
   */
  navigateTo(location: ConversationLocation): void {
    location = { ...location, target_device: location.target_device === undefined ? this.target_device : location.target_device };
    if (!location.anchor_message_id && location.scroll_offset === null) {
      const previous = [...this.conversation_history].reverse().find((item) => (
        (item.target_device ?? null) === location.target_device && item.session_id === location.session_id && item.child_task_id === location.child_task_id
      ));
      if (previous) location = { ...previous, anchor_message_id: null };
    }
    const current = this.conversation_history[this.conversation_history_index];
    if (
      current
      && (current.target_device ?? null) === location.target_device
      && current.session_id === location.session_id
      && current.child_task_id === location.child_task_id
      && current.anchor_message_id === location.anchor_message_id
    ) {
      this.#applyLocation(location);
      return;
    }
    if (this.conversation_history_index < this.conversation_history.length - 1) {
      this.conversation_history.splice(this.conversation_history_index + 1);
    }
    this.conversation_history.push(location);
    if (this.conversation_history.length > 128) this.conversation_history.shift();
    this.conversation_history_index = this.conversation_history.length - 1;
    this.#applyLocation(location);
  }

  goBack(): ConversationLocation | null {
    if (!this.can_go_back) {
      return null;
    }
    this.conversation_history_index -= 1;
    const location = this.conversation_history[this.conversation_history_index] ?? null;
    if (location) {
      this.#applyLocation(location);
    }
    return location;
  }

  goForward(): ConversationLocation | null {
    if (!this.can_go_forward) {
      return null;
    }
    this.conversation_history_index += 1;
    const location = this.conversation_history[this.conversation_history_index] ?? null;
    if (location) {
      this.#applyLocation(location);
    }
    return location;
  }

  updateCurrentScrollOffset(scroll_offset: number): void {
    const current = this.conversation_history[this.conversation_history_index];
    if (!current) {
      return;
    }
    const next_offset = Math.max(0, scroll_offset);
    if (current.scroll_offset === next_offset) {
      return;
    }
    this.conversation_history[this.conversation_history_index] = {
      ...current,
      scroll_offset: next_offset,
    };
  }

  /** 同一客户端的阅读投影；不会产生导航条目或持久化业务状态。 */
  updateReadingPosition(position: ConversationReadingPosition, generation: number, reasoning_key?: string): void {
    const current = this.current_conversation_location;
    if (!current) return;
    const previous = reasoning_key ? current.reasoning?.[reasoning_key] : current.reading;
    if (current.reading_generation === generation && previous?.following === position.following
      && previous.top === position.top && previous.anchor?.message_id === position.anchor?.message_id
      && previous.anchor?.offset === position.anchor?.offset) return;
    const same_generation = current.reading_generation === generation;
    const reasoning = { ...(same_generation ? current.reasoning : {}), ...(reasoning_key ? { [reasoning_key]: position } : {}) };
    const keys = Object.keys(reasoning);
    for (const key of keys.slice(0, Math.max(0, keys.length - 100))) delete reasoning[key];
    this.conversation_history[this.conversation_history_index] = {
      ...current,
      reading_generation: generation,
      reasoning,
      ...(reasoning_key ? {} : { reading: position, scroll_offset: position.top }),
    };
  }

  clearConversationLocations(session_id?: SessionId, target_device = this.target_device): void {
    if (!session_id) {
      this.conversation_history.clear();
      this.conversation_history_index = -1;
    } else {
      const current = this.current_conversation_location;
      this.conversation_history.replace(this.conversation_history.filter((item) => item.session_id !== session_id || (item.target_device ?? null) !== target_device));
      const retained_index = current ? this.conversation_history.indexOf(current) : -1;
      this.conversation_history_index = retained_index >= 0 ? retained_index
        : Math.min(this.conversation_history_index, this.conversation_history.length - 1);
    }
  }

  setListMode(mode: "active" | "archived"): void {
    this.list_mode = mode;
  }

  setSectionOpen(section: "workspaces" | "unbound", open: boolean): void {
    if (section === "workspaces") this.workspace_section_open = open;
    else this.unbound_section_open = open;
  }

  toggleWorkspace(workspace_id: WorkspaceId): void {
    this.workspace_expansion_initialized = true;
    if (this.expanded_workspaces.has(workspace_id)) {
      this.expanded_workspaces.delete(workspace_id);
    } else {
      this.expanded_workspaces.add(workspace_id);
    }
  }

  ensureWorkspaceExpanded(workspace_id: WorkspaceId): void {
    this.expanded_workspaces.add(workspace_id);
  }

  toggleLeftSidebar(): void {
    this.left_sidebar_open = !this.left_sidebar_open;
    if (this.can_show_right_sidebar_inline) this.right_sidebar_overlay_open = false;
  }

  toggleRightSidebar(): void {
    if (this.main_pane_hidden && this.right_sidebar_open) {
      this.#updatePaneLayout(this.current_pane_scope, { main_pane_hidden: false });
      this.right_sidebar_overlay_open = false;
      this.right_sidebar_open = false;
      return;
    }
    if (!this.can_show_right_sidebar_inline) {
      this.right_sidebar_overlay_open = !this.right_sidebar_overlay_open;
      return;
    }
    this.right_sidebar_overlay_open = false;
    this.right_sidebar_open = !this.right_sidebar_open;
    if (!this.right_sidebar_open) {
      this.#updatePaneLayout(this.current_pane_scope, { main_pane_hidden: false });
    }
  }

  openRightSidebar(): void {
    if (this.can_show_right_sidebar_inline) {
      this.right_sidebar_overlay_open = false;
      this.right_sidebar_open = true;
    } else {
      this.right_sidebar_overlay_open = true;
    }
  }

  closeRightSidebarOverlay(): void {
    this.right_sidebar_overlay_open = false;
  }

  setPaneOrder(order: WorkspacePaneOrder): void {
    this.#updatePaneLayout(this.current_pane_scope, { pane_order: order });
    this.#persistPaneOrders();
  }

  swapPaneOrder(): void {
    this.setPaneOrder(this.pane_order === "chat-first" ? "workbench-first" : "chat-first");
  }

  setMainPaneHidden(hidden: boolean): void {
    if (!hidden) {
      this.#updatePaneLayout(this.current_pane_scope, { main_pane_hidden: false });
      return;
    }
    if (this.mode !== "collaboration") return;
    this.right_sidebar_open = true;
    this.right_sidebar_overlay_open = false;
    this.#updatePaneLayout(this.current_pane_scope, { main_pane_hidden: true });
  }

  toggleMainPaneHidden(): void {
    this.setMainPaneHidden(!this.main_pane_hidden);
  }

  clearPaneLayoutForSession(session_id: SessionId, target_device: string | null = this.target_device): void {
    const scope = `${target_device ?? "local"}:session:${session_id}`;
    if (this.pane_layouts.delete(scope)) {
      this.#persistPaneOrders();
    }
  }

  setSidebarWidth(side: "left" | "right", width: number): void {
    const rounded_width = Math.round(width);
    if (side === "left") {
      this.left_sidebar_width = clamp(rounded_width, LEFT_SIDEBAR_MIN_WIDTH, this.left_sidebar_current_max_width);
    } else {
      const available = this.viewport_width - (this.left_sidebar_open ? this.left_sidebar_width : 0);
      const effective_width = clamp(rounded_width, RIGHT_SIDEBAR_MIN_WIDTH, this.right_sidebar_current_max_width);
      this.right_sidebar_width = Math.round(effective_width * RIGHT_SIDEBAR_REFERENCE_SPACE / Math.max(1, available));
    }
  }

  resetSidebarWidth(side: "left" | "right"): void {
    if (side === "left") {
      this.left_sidebar_width = LEFT_SIDEBAR_DEFAULT_WIDTH;
    } else {
      this.right_sidebar_width = RIGHT_SIDEBAR_DEFAULT_WIDTH;
    }
  }

  resetSidebarLayout(): void {
    this.left_sidebar_open = true;
    this.right_sidebar_open = true;
    this.right_sidebar_overlay_open = false;
    if (this.pane_layouts.delete(this.current_pane_scope)) {
      this.#persistPaneOrders();
    }
    this.left_sidebar_width = LEFT_SIDEBAR_DEFAULT_WIDTH;
    this.right_sidebar_width = RIGHT_SIDEBAR_DEFAULT_WIDTH;
  }

  setViewportWidth(width: number): void {
    this.viewport_width = Math.max(0, Math.round(width));
    if (this.can_show_right_sidebar_inline) this.right_sidebar_overlay_open = false;
  }

  requestConversationAnchor(message_id: MessageId, follow_output = false): void {
    this.conversation_anchor_message_id = message_id;
    this.conversation_anchor_follows_output = follow_output;
  }

  consumeConversationAnchor(message_id: MessageId): void {
    if (this.conversation_anchor_message_id === message_id) {
      this.conversation_anchor_message_id = null;
    }
  }

  applyPreferences(preferences: {
    readonly left_sidebar_open: boolean;
    readonly right_sidebar_open: boolean;
    readonly left_sidebar_width: number;
    readonly right_sidebar_width: number;
    readonly pane_order?: WorkspacePaneOrder;
    readonly expanded_workspace_ids: readonly WorkspaceId[] | null;
  }): void {
    this.left_sidebar_open = preferences.left_sidebar_open;
    this.right_sidebar_open = preferences.right_sidebar_open;
    this.left_sidebar_width = clamp(
      Number.isFinite(preferences.left_sidebar_width) ? preferences.left_sidebar_width : LEFT_SIDEBAR_DEFAULT_WIDTH,
      LEFT_SIDEBAR_MIN_WIDTH,
      LEFT_SIDEBAR_MAX_WIDTH,
    );
    this.right_sidebar_width = clamp(
      Number.isFinite(preferences.right_sidebar_width) ? preferences.right_sidebar_width : RIGHT_SIDEBAR_DEFAULT_WIDTH,
      1,
      Number.MAX_SAFE_INTEGER,
    );
    this.expanded_workspaces.clear();
    this.workspace_expansion_initialized = preferences.expanded_workspace_ids !== null;
    if (preferences.expanded_workspace_ids) {
      for (const workspace_id of preferences.expanded_workspace_ids) {
        this.expanded_workspaces.add(workspace_id);
      }
    }
  }

  #updatePaneLayout(scope: string, patch: Partial<WorkspacePaneLayout>): void {
    const current = this.pane_layouts.get(scope) ?? { pane_order: "chat-first" as const, main_pane_hidden: false };
    const next: WorkspacePaneLayout = {
      pane_order: patch.pane_order ?? current.pane_order,
      main_pane_hidden: patch.main_pane_hidden ?? current.main_pane_hidden,
    };
    if (next.pane_order === "chat-first" && !next.main_pane_hidden) {
      this.pane_layouts.delete(scope);
    } else {
      // 仅更新目标会话，顺便刷新插入顺序供上限淘汰。
      this.pane_layouts.delete(scope);
      this.pane_layouts.set(scope, next);
    }
  }

  #loadPersistedPaneOrders(): void {
    try {
      if (typeof window === "undefined" || !window.localStorage) return;
      const raw = window.localStorage.getItem(PANE_ORDER_STORAGE_KEY);
      if (!raw) return;
      const parsed: unknown = JSON.parse(raw);
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return;
      for (const [scope, order] of Object.entries(parsed as Record<string, unknown>)) {
        if (order === "workbench-first" && typeof scope === "string" && scope.length <= 256) {
          this.pane_layouts.set(scope, { pane_order: "workbench-first", main_pane_hidden: false });
        }
      }
    } catch {
      // 存储不可用或损坏时按默认布局启动。
    }
  }

  #persistPaneOrders(): void {
    try {
      if (typeof window === "undefined" || !window.localStorage) return;
      const entries = [...this.pane_layouts.entries()]
        .filter(([, layout]) => layout.pane_order === "workbench-first")
        .slice(-MAX_PERSISTED_PANE_SCOPES);
      if (entries.length === 0) {
        window.localStorage.removeItem(PANE_ORDER_STORAGE_KEY);
        return;
      }
      const record: Record<string, WorkspacePaneOrder> = {};
      for (const [scope, layout] of entries) {
        record[scope] = layout.pane_order;
      }
      window.localStorage.setItem(PANE_ORDER_STORAGE_KEY, JSON.stringify(record));
    } catch {
      // 静默忽略存储配额限制。
    }
  }

  #applyLocation(location: ConversationLocation): void {
    this.target_device = location.target_device ?? null;
    this.selected_session_id = location.session_id;
    this.selected_draft_key = null;
    this.selected_child_task_id = location.child_task_id;
    this.conversation_anchor_message_id = location.anchor_message_id;
    this.conversation_anchor_follows_output = false;
  }

  #effectiveSidebarLayout(): Readonly<{
    left_open: boolean;
    left_width: number;
    right_open: boolean;
    right_width: number;
    main_hidden: boolean;
  }> {
    const left_width = this.left_sidebar_open ? this.left_sidebar_width : 0;
    const available = this.viewport_width - left_width;
    // 右侧栏位在协作模式放资源栏，在助理模式放助理右侧栏，展开状态按模式取用。
    const requested = this.mode === "assistant" ? this.assistant_panel_open : this.right_sidebar_open;
    const main_hidden = this.mode === "collaboration"
      && this.main_pane_hidden
      && this.right_sidebar_open
      && available >= RIGHT_SIDEBAR_MIN_WIDTH;
    const right_open = main_hidden
      || (requested && available >= CONVERSATION_MIN_WIDTH + RIGHT_SIDEBAR_MIN_WIDTH);
    return {
      left_open: this.left_sidebar_open,
      left_width,
      right_open,
      main_hidden,
      right_width: right_open
        ? (main_hidden
          ? available
          : clamp(
            Math.round(available * this.right_sidebar_width / RIGHT_SIDEBAR_REFERENCE_SPACE),
            RIGHT_SIDEBAR_MIN_WIDTH,
            available - CONVERSATION_MIN_WIDTH,
          ))
        : 0,
    };
  }
}

function clamp(value: number, minimum: number, maximum: number): number {
  if (!Number.isFinite(value)) return minimum;
  return Math.min(maximum, Math.max(minimum, Math.round(value)));
}
