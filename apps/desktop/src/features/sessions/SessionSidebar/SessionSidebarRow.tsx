import { observer } from "mobx-react-lite";
import { useEffect, useRef, useState } from "react";
import type { PrepareDeleteSessionResult, SessionId, SessionSummary } from "@ez-assistant/protocol";
import { useOptionalAppMessage } from "../../../components/AppMessage";
import {
  ContextMenu,
  type ContextMenuItem,
  type ContextMenuLocation,
} from "../../../components/ContextMenu";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "../../../components/DropdownMenu";
import { Icon, type IconName } from "../../../components/Icon";
import { useInputMethodGuard } from "../../../components/InputMethodGuard";
import { PresenceBoundary } from "../../../components/Presence";
import { useRootStore } from "../../../stores/RootStoreContext";
import { SessionActionDialog } from "../SessionActionDialog";
import styles from "./index.module.scss";

export const SessionSidebarRow = observer(function SessionSidebarRow(props: Readonly<{
  session_id: SessionId;
  title: string;
  tooltip: string;
  device: string | null;
  session?: SessionSummary;
  is_pinned: boolean;
  can_pin: boolean;
  pin_disabled: boolean;
  on_toggle_pin: () => void;
  selected: boolean;
  running: boolean;
  variant?: "pinned";
  prefix_icon?: IconName;
  time_label?: string;
  scope_attr?: string;
  item_attr?: string;
  aria_busy?: boolean;
  animate_title?: boolean;
  on_select: () => void;
}>) {
  const store = useRootStore();
  const show_message = useOptionalAppMessage();
  const [editing, setEditing] = useState(false);
  const [draft_title, setDraftTitle] = useState(props.title);
  const [context_menu, setContextMenu] = useState<ContextMenuLocation | null>(null);
  const [delete_preview, setDeletePreview] = useState<PrepareDeleteSessionResult | null>(null);
  const cancel_blur_ref = useRef(false);
  const input_method = useInputMethodGuard();

  useEffect(() => {
    setEditing(false);
    setDraftTitle(props.title);
  }, [props.session_id, props.title]);

  const session = props.session;
  const is_archived = session?.lifecycle === "archived";
  const is_controller = session?.role === "controller";
  const connected = props.device
    ? store.network.contexts.get(props.device)?.connection.state === "connected"
    : store.local_connection.state === "connected";
  const blocks_archive = Boolean(
    session?.active_run_id
    || session?.queued_input_count
    || session?.pending_approval_count,
  );
  const can_rename = Boolean(session && !is_archived && connected);
  const can_export = Boolean(session && connected);
  const can_archive = Boolean(session && !is_archived && !is_controller && connected);
  const can_restore = Boolean(session && is_archived && connected);
  const can_delete = Boolean(session && !is_controller && connected);
  const rename_disabled = store.pending_session_action || store.composer_pending;

  function startRename() {
    if (!can_rename || rename_disabled) return;
    setDraftTitle(props.title);
    setEditing(true);
  }

  function finishRename() {
    if (!editing) return;
    setEditing(false);
    const next = draft_title.trim();
    if (!next || next === props.title) {
      setDraftTitle(props.title);
      return;
    }
    void store.renameSession(props.session_id, next, props.device).then((saved) => {
      if (!saved) {
        setDraftTitle(props.title);
      }
    });
  }

  function copySessionId() {
    void store.copySessionId(props.session_id).then((copied) => {
      if (copied) {
        show_message?.("已复制会话 ID", "success");
      }
    });
  }

  async function prepareDelete() {
    if (!can_delete) return;
    const preview = await store.prepareDeleteSession(props.session_id, props.device);
    if (preview) {
      setDeletePreview(preview);
    }
  }

  async function confirmDelete() {
    if (!delete_preview) return;
    const deleted = await store.deleteSession(delete_preview, props.device);
    if (deleted) {
      setDeletePreview(null);
    }
  }

  const context_items: ContextMenuItem[] = [];
  if (!props.device && props.session?.role !== "controller") {
    context_items.push({
      label: "在右侧栏打开（Side chat）",
      disabled: store.sidebar_connection.state !== "connected",
      on_select: () => { store.openSessionInSideChat(props.session_id); },
    });
  }
  if (can_rename) {
    context_items.push({
      label: "重命名",
      disabled: rename_disabled,
      on_select: startRename,
    });
  }
  if (props.can_pin) {
    context_items.push({
      label: props.is_pinned ? "取消置顶" : "置顶",
      disabled: props.pin_disabled,
      on_select: props.on_toggle_pin,
    });
  }
  context_items.push({
    label: "复制会话 ID",
    on_select: copySessionId,
  });
  if (can_export) {
    context_items.push({
      label: "导出 Markdown",
      disabled: store.pending_session_action,
      on_select: () => void store.exportSession(props.session_id, props.title, props.device),
    });
  }
  if (can_archive) {
    context_items.push({
      label: "归档会话",
      disabled: blocks_archive || store.pending_session_action,
      on_select: () => void store.archiveSession(props.session_id, props.device),
    });
  }
  if (can_restore) {
    context_items.push({
      label: "恢复会话",
      disabled: store.pending_session_action,
      on_select: () => void store.restoreSession(props.session_id, props.device),
    });
  }
  if (can_delete) {
    context_items.push({
      label: "永久删除",
      disabled: blocks_archive || store.pending_session_action,
      on_select: () => void prepareDelete(),
    });
  }

  const target_resources = props.device
    ? store.network.contexts.get(props.device)?.resources ?? store.local_resource_workspace
    : store.local_resource_workspace;

  return (
    <>
      <div
        className={styles.session_row}
        data-sidebar-scope={editing ? undefined : props.scope_attr}
        data-sidebar-item={editing ? undefined : props.item_attr}
        aria-busy={props.aria_busy}
        data-variant={props.variant}
        data-editing={editing || undefined}
        data-has-actions={!editing}
        data-selected={props.selected}
        onContextMenu={(event) => {
          if (editing) return;
          event.preventDefault();
          setContextMenu({ x: event.clientX, y: event.clientY });
        }}
      >
        {editing ? (
          <input
            aria-label="重命名会话"
            autoFocus
            className={styles.session_rename_input}
            maxLength={80}
            onBlur={() => {
              if (cancel_blur_ref.current) {
                cancel_blur_ref.current = false;
                return;
              }
              finishRename();
            }}
            onChange={(event) => setDraftTitle(event.currentTarget.value)}
            onClick={(event) => event.stopPropagation()}
            onCompositionEnd={input_method.onCompositionEnd}
            onCompositionStart={input_method.onCompositionStart}
            onFocus={(event) => event.currentTarget.select()}
            onKeyDown={(event) => {
              event.stopPropagation();
              if (input_method.shouldIgnoreKeyDown(event)) return;
              if (event.key === "Enter") {
                event.preventDefault();
                finishRename();
              } else if (event.key === "Escape") {
                event.preventDefault();
                cancel_blur_ref.current = true;
                setEditing(false);
                setDraftTitle(props.title);
              }
            }}
            onKeyUp={input_method.onKeyUp}
            onPointerDown={(event) => event.stopPropagation()}
            placeholder="请输入会话标题"
            value={draft_title}
          />
        ) : (
          <>
            <button
              aria-current={props.selected ? "page" : undefined}
              className={styles.session_open}
              data-navigation-action
              data-sidebar-handle
              onClick={props.on_select}
              onKeyDown={(event) => {
                if (event.key === "F2" && can_rename) {
                  event.preventDefault();
                  startRename();
                }
              }}
              title={props.tooltip}
              type="button"
            >
              {props.prefix_icon && <Icon name={props.prefix_icon} size={14} />}
              <span
                className={props.animate_title ? `${styles.session_title} ${styles.title_refresh}` : styles.session_title}
                key={props.animate_title ? props.title : undefined}
              >
                {props.title}
              </span>
            </button>
            {props.can_pin && (
              <button
                aria-label={`${props.is_pinned ? "取消置顶" : "置顶"} ${props.title}`}
                className={styles.session_pin_action}
                disabled={props.pin_disabled}
                onClick={props.on_toggle_pin}
                title={props.is_pinned ? "取消置顶" : "置顶"}
                type="button"
              >
                <Icon name={props.is_pinned ? "pin" : "pin-outline"} size={14} />
              </button>
            )}
            <DropdownMenu className={styles.session_menu_root}>
              <DropdownMenuTrigger
                aria-label={`更多操作 ${props.title}`}
                className={styles.session_more_action}
                title="更多会话操作"
              >
                <Icon name="more" size={14} />
              </DropdownMenuTrigger>
              <DropdownMenuContent aria-label={`更多操作 ${props.title}`}>
                {can_rename && (
                  <DropdownMenuItem disabled={rename_disabled} onSelect={startRename}>
                    <Icon name="edit" size={15} />
                    <span>重命名</span>
                  </DropdownMenuItem>
                )}
                {props.can_pin && (
                  <DropdownMenuItem disabled={props.pin_disabled} onSelect={props.on_toggle_pin}>
                    <Icon name={props.is_pinned ? "pin" : "pin-outline"} size={15} />
                    <span>{props.is_pinned ? "取消置顶" : "置顶"}</span>
                  </DropdownMenuItem>
                )}
                <DropdownMenuItem onSelect={copySessionId}>
                  <Icon name="copy" size={15} />
                  <span>复制会话 ID</span>
                </DropdownMenuItem>
                {can_export && (
                  <DropdownMenuItem
                    disabled={store.pending_session_action}
                    onSelect={() => void store.exportSession(props.session_id, props.title, props.device)}
                  >
                    <Icon name="download" size={15} />
                    <span>导出 Markdown</span>
                  </DropdownMenuItem>
                )}
                {(can_archive || can_restore || can_delete) && (
                  <div aria-orientation="horizontal" className={styles.session_menu_separator} role="separator" />
                )}
                {can_archive && (
                  <DropdownMenuItem
                    disabled={blocks_archive || store.pending_session_action}
                    onSelect={() => void store.archiveSession(props.session_id, props.device)}
                    title={blocks_archive ? "运行、队列或审批尚未结束" : undefined}
                  >
                    <Icon name="archive" size={15} />
                    <span>归档会话</span>
                  </DropdownMenuItem>
                )}
                {can_restore && (
                  <DropdownMenuItem
                    disabled={store.pending_session_action}
                    onSelect={() => void store.restoreSession(props.session_id, props.device)}
                  >
                    <Icon name="refresh" size={15} />
                    <span>恢复会话</span>
                  </DropdownMenuItem>
                )}
                {can_delete && (
                  <DropdownMenuItem
                    className={styles.session_delete_action}
                    disabled={blocks_archive || store.pending_session_action}
                    onSelect={() => void prepareDelete()}
                    title={blocks_archive ? "运行、队列或审批尚未结束" : undefined}
                  >
                    <Icon name="trash" size={15} />
                    <span>永久删除</span>
                  </DropdownMenuItem>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
            {props.running ? (
              <svg
                aria-label="正在运行"
                className={styles.loading_ring}
                role="img"
                viewBox="0 0 16 16"
              >
                <circle className={styles.loading_ring_track} cx="8" cy="8" r="6" />
                <circle className={styles.loading_ring_arc} cx="8" cy="8" r="6" />
              </svg>
            ) : props.time_label ? (
              <time className={styles.session_time}>{props.time_label}</time>
            ) : null}
          </>
        )}
      </div>
      {context_menu && (
        <ContextMenu
          aria_label={`${props.title} 会话操作`}
          items={context_items}
          location={context_menu}
          on_close={() => setContextMenu(null)}
        />
      )}
      <PresenceBoundary present={delete_preview !== null}>
        {delete_preview && (
          <SessionActionDialog
            confirm_label="永久删除"
            is_danger
            is_pending={store.pending_session_action}
            on_cancel={() => setDeletePreview(null)}
            on_confirm={() => void confirmDelete()}
            title="永久删除这个会话？"
          >
            <p><strong>{delete_preview.session.title}</strong> 将从本机永久移除，此操作无法撤销。</p>
            <p>
              将删除 {delete_preview.impact.message_count} 条消息、{delete_preview.impact.run_count} 条运行记录、
              {delete_preview.impact.child_task_count} 个子任务和 {delete_preview.impact.attachment_count} 个附件引用。
              工作目录中的用户文件不会被删除。
            </p>
            {target_resources.runningTerminalCount(`session:${delete_preview.session.session_id}`) > 0 && (
              <p>同时关闭该会话的 {target_resources.runningTerminalCount(`session:${delete_preview.session.session_id}`)} 个终端，终端内运行的进程将结束。</p>
            )}
            {store.interaction_error && <p role="alert">{store.interaction_error}</p>}
          </SessionActionDialog>
        )}
      </PresenceBoundary>
    </>
  );
});
