import { action, computed, makeObservable, observable, runInAction } from "mobx";
import type { PluginOperationSnapshot, PluginPackageSelection, RuntimeEvent } from "@ez-assistant/protocol";
import type { RuntimeClient } from "../runtime-client/RuntimeClient";

export type PluginOperationIntent =
  | Readonly<{ type: "install"; packages: readonly PluginPackageSelection[]; file?: File }>
  | Readonly<{ type: "uninstall"; name: string; sha256: string; clear_data: boolean }>;

export type TrackedPluginOperation = Readonly<{
  snapshot: PluginOperationSnapshot;
  label: string;
  error: string | null;
  notify_on_terminal: boolean;
  notified: boolean;
}>;

export type PluginOperationNotification = Readonly<{
  id: number;
  kind: "success" | "error";
  text: string;
}>;

export function isTerminalPluginPhase(phase: PluginOperationSnapshot["phase"]): boolean {
  return phase === "succeeded" || phase === "failed" || phase === "cancelled" || phase === "interrupted";
}

export function isActivePluginOperation(snapshot: PluginOperationSnapshot): boolean {
  return !isTerminalPluginPhase(snapshot.phase) && !snapshot.cleanup_required;
}

export function pluginOperationPercent(snapshot: PluginOperationSnapshot): number | null {
  if (snapshot.received_bytes == null || !snapshot.total_bytes) return null;
  return Math.min(100, Math.round((snapshot.received_bytes / snapshot.total_bytes) * 100));
}

export function pluginOperationActionLabel(kind: PluginOperationSnapshot["kind"]): string {
  switch (kind) {
    case "uninstall": return "卸载";
    case "update": return "更新";
    case "install": return "安装";
  }
}

export function pluginOperationPhaseLabel(snapshot: PluginOperationSnapshot): string {
  if (snapshot.cleanup_required) return "插件目录清理受阻";
  const download_complete = snapshot.phase === "preparing"
    && snapshot.received_bytes != null
    && snapshot.total_bytes != null
    && snapshot.received_bytes >= snapshot.total_bytes;
  switch (snapshot.phase) {
    case "accepted": return "等待开始";
    case "preparing": return download_complete ? "文件已接收，正在校验并解包" : "正在下载、校验或解包";
    case "committing": return "正在发布插件";
    case "cleaning": return "正在清理过程文件";
    case "succeeded": return "插件操作已完成";
    case "failed": return "插件操作失败";
    case "cancelled": return "已取消";
    case "interrupted": return "操作中断，请检查 Host 状态";
  }
}

export class PluginOperationsStore {
  readonly operations = observable.map<string, TrackedPluginOperation>({}, { deep: false });
  readonly notifications = observable.array<PluginOperationNotification>([], { deep: false });
  revision = 0;

  #client: RuntimeClient | null = null;
  #poll_timer: number | null = null;
  #uploads = new Map<string, AbortController>();
  #next_notification_id = 0;

  constructor() {
    makeObservable(this, {
      operations: observable,
      notifications: observable,
      revision: observable,
      active_operations: computed,
      active_count: computed,
      active_percent: computed,
      connect: action,
      syncOperations: action,
      markNotified: action,
      consumeNotification: action,
      dispose: action,
    });
  }

  get active_operations(): readonly TrackedPluginOperation[] {
    return Array.from(this.operations.values()).filter((item) => isActivePluginOperation(item.snapshot));
  }

  get active_count(): number {
    return this.active_operations.length;
  }

  get active_percent(): number | null {
    let received = 0;
    let total = 0;
    for (const item of this.active_operations) {
      if (item.snapshot.received_bytes != null && item.snapshot.total_bytes) {
        received += item.snapshot.received_bytes;
        total += item.snapshot.total_bytes;
      }
    }
    if (total <= 0) return null;
    return Math.min(100, Math.round((received / total) * 100));
  }

  connect(client: RuntimeClient | null): void {
    if (this.#client === client) return;
    this.#stopPolling();
    for (const controller of this.#uploads.values()) controller.abort();
    this.#uploads.clear();
    this.#client = client;
    this.operations.clear();
    if (client) {
      void this.refreshAll(client);
    }
  }

  async refreshAll(client = this.#client): Promise<void> {
    if (!client) return;
    try {
      const result = await client.command({ type: "list_plugins", payload: {} });
      if (this.#client !== client) return;
      this.syncOperations(result.payload.operations);
    } catch {
      // Host 尚未就绪或已断开时忽略，等待下次事件或手动刷新。
    }
  }

  syncOperations(list: readonly PluginOperationSnapshot[]): void {
    for (const snapshot of list) {
      const existing = this.operations.get(snapshot.key);
      const active = isActivePluginOperation(snapshot);
      // 首次从 Host 同步到的进行中操作也应在结束时通知；历史终态记录不重复通知。
      const notify_on_terminal = existing?.notify_on_terminal ?? active;
      this.#upsertSnapshot(snapshot, existing?.label, existing?.error ?? null, notify_on_terminal);
    }
    this.#syncPolling();
  }

  async startOperation(client: RuntimeClient, intent: PluginOperationIntent): Promise<PluginOperationSnapshot> {
    const operation_key = typeof crypto.randomUUID === "function"
      ? `plugin-${crypto.randomUUID()}`
      : `plugin-${Date.now()}-${Math.random().toString(16).slice(2)}`;
    const label = intent.type === "install"
      ? intent.packages.map((item) => item.name).join("、")
      : intent.name;
    const result = intent.type === "install"
      ? (await client.command({
          type: "begin_plugin_install",
          payload: { key: operation_key, packages: [...intent.packages] },
        })).payload
      : (await client.command({
          type: "uninstall_plugin",
          payload: {
            key: operation_key,
            name: intent.name,
            expected_active_sha256: intent.sha256,
            clear_data: intent.clear_data,
          },
        })).payload;

    runInAction(() => {
      this.#upsertSnapshot(result, label, null, true);
      this.#syncPolling();
    });

    if (intent.type === "install" && intent.file) {
      const controller = new AbortController();
      this.#uploads.set(operation_key, controller);
      const file = intent.file;
      void client.uploadPluginPackage(operation_key, file, controller.signal).then(
        (uploaded) => {
          runInAction(() => {
            this.#uploads.delete(operation_key);
            this.#upsertSnapshot(uploaded, label, null, true);
            this.#syncPolling();
          });
        },
        (cause: unknown) => {
          runInAction(() => {
            this.#uploads.delete(operation_key);
            const current = this.operations.get(operation_key);
            if (current && !controller.signal.aborted) {
              this.operations.set(operation_key, {
                ...current,
                error: cause instanceof Error ? cause.message : "插件上传失败，请重试。",
              });
            }
            this.#syncPolling();
          });
        },
      );
    }

    return result;
  }

  async cancelOperation(client: RuntimeClient, key: string): Promise<PluginOperationSnapshot> {
    this.#uploads.get(key)?.abort();
    this.#uploads.delete(key);
    const result = (await client.command({ type: "cancel_plugin_operation", payload: { key } })).payload;
    runInAction(() => {
      const existing = this.operations.get(key);
      this.#upsertSnapshot(result, existing?.label, null, existing?.notify_on_terminal ?? false);
      this.#syncPolling();
    });
    return result;
  }

  async refreshOperation(client: RuntimeClient, key: string): Promise<PluginOperationSnapshot | null> {
    try {
      const next = (await client.command({ type: "get_plugin_operation", payload: { key } })).payload;
      runInAction(() => {
        const existing = this.operations.get(key);
        this.#upsertSnapshot(next, existing?.label, existing?.error ?? null, existing?.notify_on_terminal ?? isActivePluginOperation(next));
        this.#syncPolling();
      });
      return next;
    } catch {
      return null;
    }
  }

  observeEvent = (event: RuntimeEvent): void => {
    if (event.type !== "plugin_operation_changed" || !this.#client) return;
    void this.refreshOperation(this.#client, event.key);
  };

  markNotified(key: string): void {
    const existing = this.operations.get(key);
    if (!existing || existing.notified) return;
    this.operations.set(key, { ...existing, notified: true });
  }

  consumeNotification(id: number): void {
    const index = this.notifications.findIndex((item) => item.id === id);
    if (index >= 0) this.notifications.splice(index, 1);
  }

  dispose(): void {
    this.connect(null);
    this.notifications.clear();
  }

  #upsertSnapshot(
    snapshot: PluginOperationSnapshot,
    label: string | undefined,
    error: string | null,
    notify_on_terminal: boolean,
  ): void {
    const existing = this.operations.get(snapshot.key);
    const resolved_label = label && label.trim().length > 0
      ? label
      : existing?.label && existing.label.trim().length > 0
        ? existing.label
        : snapshot.committed_names.length > 0
          ? snapshot.committed_names.join("、")
          : snapshot.key;

    const was_terminal = existing ? isTerminalPluginPhase(existing.snapshot.phase) : false;
    const now_terminal = isTerminalPluginPhase(snapshot.phase);
    let notified = existing?.notified ?? false;

    if (now_terminal && notify_on_terminal && !notified) {
      notified = true;
      const action = pluginOperationActionLabel(snapshot.kind);
      if (snapshot.phase === "succeeded") {
        this.notifications.push({
          id: ++this.#next_notification_id,
          kind: "success",
          text: `插件「${resolved_label}」${action}已完成。`,
        });
      } else if (snapshot.phase === "failed" || snapshot.phase === "interrupted") {
        this.notifications.push({
          id: ++this.#next_notification_id,
          kind: "error",
          text: `插件「${resolved_label}」${action}失败${snapshot.error_code ? `：${snapshot.error_code}` : "。"}`,
        });
      }
    }

    if (now_terminal && !was_terminal) {
      this.revision += 1;
    }

    this.operations.set(snapshot.key, {
      snapshot,
      label: resolved_label,
      error,
      notify_on_terminal,
      notified,
    });
  }

  #syncPolling(): void {
    const has_pollable = Array.from(this.operations.values()).some(
      (item) => isActivePluginOperation(item.snapshot)
        || (item.snapshot.cleanup_required && item.snapshot.phase !== "failed"),
    );
    if (has_pollable && this.#client) {
      if (this.#poll_timer === null) {
        this.#poll_timer = window.setInterval(() => {
          const client = this.#client;
          if (!client) {
            this.#stopPolling();
            return;
          }
          const keys = Array.from(this.operations.values())
            .filter((item) => isActivePluginOperation(item.snapshot)
              || (item.snapshot.cleanup_required && item.snapshot.phase !== "failed"))
            .map((item) => item.snapshot.key);
          if (keys.length === 0) {
            this.#stopPolling();
            return;
          }
          for (const key of keys) {
            void this.refreshOperation(client, key);
          }
        }, 600);
      }
    } else {
      this.#stopPolling();
    }
  }

  #stopPolling(): void {
    if (this.#poll_timer !== null) {
      window.clearInterval(this.#poll_timer);
      this.#poll_timer = null;
    }
  }
}
