import { observer } from "mobx-react-lite";
import { useEffect, useRef, useState } from "react";
import type { PluginOperationSnapshot } from "@ez-assistant/protocol";
import { Button } from "../../../components/Button";
import { Dialog } from "../../../components/Dialog";
import type { RuntimeClient } from "../../../runtime-client/RuntimeClient";
import {
  isTerminalPluginPhase,
  pluginOperationActionLabel,
  pluginOperationPercent,
  pluginOperationPhaseLabel,
  type PluginOperationIntent,
  type PluginOperationsStore,
} from "../../../stores/PluginOperationsStore";
import styles from "./PluginSettingsPage.module.scss";

export type { PluginOperationIntent };

export const PluginOperationDialog = observer(function PluginOperationDialog(props: Readonly<{
  client: RuntimeClient;
  intent: PluginOperationIntent | null;
  initial_snapshot?: PluginOperationSnapshot | null;
  operations_store?: PluginOperationsStore | null;
  on_close: () => void;
  on_complete: () => void;
  on_retry?: () => void;
  auto_begin?: boolean;
}>) {
  const [local_snapshot, setLocalSnapshot] = useState<PluginOperationSnapshot | null>(props.initial_snapshot ?? null);
  const [active_key, setActiveKey] = useState<string | null>(props.initial_snapshot?.key ?? null);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [cancel_pending, setCancelPending] = useState(false);
  const auto_begin_started = useRef(false);
  const done_ref = useRef(false);
  const upload_abort = useRef<AbortController | null>(null);

  const tracked = active_key ? props.operations_store?.operations.get(active_key) : undefined;
  const snapshot = tracked?.snapshot ?? local_snapshot;
  const effective_error = error ?? tracked?.error ?? null;
  const key = snapshot?.key ?? active_key;
  const cleanup_blocked = Boolean(snapshot?.cleanup_required);
  const running = pending || Boolean(snapshot && !isTerminalPluginPhase(snapshot.phase) && !cleanup_blocked);
  const creating = pending && !snapshot;

  useEffect(() => {
    if (props.auto_begin && !auto_begin_started.current && !snapshot) {
      auto_begin_started.current = true;
      void begin();
    }
  }, [props.auto_begin]);

  useEffect(() => {
    // 查看历史操作只展示已保存的结果，不再次发出本次操作完成通知。
    if (props.intent && snapshot?.phase === "succeeded" && !done_ref.current) {
      done_ref.current = true;
      if (key) props.operations_store?.markNotified(key);
      props.on_complete();
    }
  }, [snapshot?.phase, props.intent, props.on_complete, key, props.operations_store]);

  useEffect(() => {
    if (props.operations_store) return undefined;
    if (!key || (snapshot && isTerminalPluginPhase(snapshot.phase) && (!snapshot.cleanup_required || snapshot.phase === "failed"))) {
      return undefined;
    }
    let active = true;
    async function refresh() {
      try {
        const next = await props.client.command({ type: "get_plugin_operation", payload: { key: key! } });
        if (!active) return;
        setLocalSnapshot((current) => current && isTerminalPluginPhase(current.phase) && !current.cleanup_required ? current : next.payload);
      } catch (cause: unknown) {
        if (active) setError(message(cause));
      }
    }
    void refresh();
    const timer = window.setInterval(() => void refresh(), 600);
    return () => { active = false; window.clearInterval(timer); };
  }, [key, snapshot?.phase, snapshot?.cleanup_required, props.client, props.operations_store]);

  async function begin() {
    if (running || !props.intent) return;
    setPending(true);
    setError(null);
    try {
      if (props.operations_store) {
        const result = await props.operations_store.startOperation(props.client, props.intent);
        setActiveKey(result.key);
        setLocalSnapshot(result);
        return;
      }
      const operation_key = typeof crypto.randomUUID === "function"
        ? `plugin-${crypto.randomUUID()}`
        : `plugin-${Date.now()}-${Math.random().toString(16).slice(2)}`;
      let result: PluginOperationSnapshot;
      if (props.intent.type === "install") {
        result = (await props.client.command({
          type: "begin_plugin_install",
          payload: { key: operation_key, packages: [...props.intent.packages] },
        })).payload;
      } else {
        result = (await props.client.command({
          type: "uninstall_plugin",
          payload: {
            key: operation_key,
            name: props.intent.name,
            expected_active_sha256: props.intent.sha256,
            clear_data: props.intent.clear_data,
          },
        })).payload;
      }
      setActiveKey(result.key);
      setLocalSnapshot(result);
      if (props.intent.type === "install" && props.intent.file) {
        const controller = new AbortController();
        upload_abort.current = controller;
        try {
          const uploaded = await props.client.uploadPluginPackage(operation_key, props.intent.file, controller.signal);
          setLocalSnapshot(uploaded);
        } catch (cause: unknown) {
          // Host 仍是操作权威；上传结果未知时继续轮询原 key。
          setError(message(cause));
        } finally {
          upload_abort.current = null;
        }
      }
    } catch (cause: unknown) {
      setError(message(cause));
    } finally {
      setPending(false);
    }
  }

  async function cancel() {
    if (!key || cancel_pending) return;
    setCancelPending(true);
    try {
      if (props.operations_store) {
        const result = await props.operations_store.cancelOperation(props.client, key);
        setLocalSnapshot(result);
      } else {
        upload_abort.current?.abort();
        const result = await props.client.command({ type: "cancel_plugin_operation", payload: { key } });
        setLocalSnapshot(result.payload);
      }
    } catch (cause: unknown) {
      setError(message(cause));
    } finally {
      setCancelPending(false);
    }
  }

  const close = () => {
    if (!creating) props.on_close();
  };
  const action = props.intent?.type === "uninstall"
    ? "卸载"
    : snapshot
      ? pluginOperationActionLabel(snapshot.kind)
      : props.intent?.type === "install" && props.intent.packages.some((item) => item.expected_active_sha256)
        ? "更新"
        : "安装";
  const names = props.intent?.type === "install"
    ? props.intent.packages.map((item) => item.name)
    : props.intent?.type === "uninstall"
      ? [props.intent.name]
      : tracked?.label
        ? [tracked.label]
        : snapshot?.committed_names ?? [];
  const percent = snapshot ? pluginOperationPercent(snapshot) : null;
  const download_complete = snapshot?.phase === "preparing" && snapshot.received_bytes != null
    && snapshot.total_bytes != null && snapshot.received_bytes >= snapshot.total_bytes;

  return <Dialog
    aria_label={`${action}插件`}
    backdrop_class_name={styles.backdrop}
    dialog_class_name={styles.operation_dialog}
    dismissible={!creating}
    motion="gsap"
    on_close={close}
  >
    <h3>{action}插件</h3>
    <p>{names.join("、")}</p>
    {!snapshot && props.intent?.type === "install" && <ul className={styles.package_list}>{props.intent.packages.map((item) => <li key={item.name}><strong>{item.name}</strong><span>{item.version} · {formatBytes(item.size_bytes)} · {item.origin.type === "center" ? "企业中心" : "个人上传"}</span><code title={item.sha256}>{item.sha256}</code></li>)}</ul>}
    {!snapshot && props.intent?.type === "uninstall" && <p>{props.intent.clear_data ? "同时清除该插件的用户配置与运行数据。" : "保留该插件的用户配置与运行数据。"}项目产物不受影响。</p>}
    {snapshot && <div className={styles.progress} role="status">
      <strong>{pluginOperationPhaseLabel(snapshot)}</strong>
      {snapshot.received_bytes != null && <>
        {download_complete ? <progress aria-label="正在校验并解包插件" />
          : <progress aria-label="正在传输插件包" max={snapshot.total_bytes || 1} value={snapshot.received_bytes} />}
        <span>{download_complete ? `文件传输完成：${formatBytes(snapshot.received_bytes)}；正在处理插件包`
          : `文件传输：${formatBytes(snapshot.received_bytes)} / ${snapshot.total_bytes ? formatBytes(snapshot.total_bytes) : "总量未知"}${percent !== null ? ` · ${percent}%` : ""}`}</span>
      </>}
      {snapshot.committed_names.length > 0 && <span>已完成：{snapshot.committed_names.join("、")}</span>}
      {snapshot.error_code && <span className={styles.error}>原因：{snapshot.error_code}</span>}
      {snapshot.cleanup_required && <span className={styles.error}>{snapshot.phase === "failed" ? "此失败记录不影响其他插件操作。" : "应用会自动重试清理，其他插件操作可继续。"}</span>}
    </div>}
    {creating && <p role="status">正在创建操作…</p>}
    {effective_error && <p className={styles.error} role="alert">{effective_error}</p>}
    <footer className={styles.actions}>
      {running ? <>
        <Button disabled={cancel_pending || !key} onClick={() => void cancel()}>{cancel_pending ? "正在取消…" : "取消操作"}</Button>
        {!creating && <Button onClick={close} variant="primary">后台运行</Button>}
      </> : <Button onClick={close}>关闭</Button>}
      {!snapshot && props.intent && !props.auto_begin && <Button disabled={pending} onClick={() => void begin()} variant={props.intent.type === "uninstall" ? "danger" : "primary"}>{props.intent.type === "install" ? `确认并开始${action}` : "确认卸载"}</Button>}
      {snapshot && isTerminalPluginPhase(snapshot.phase) && snapshot.phase !== "succeeded" && !snapshot.cleanup_required && props.on_retry
        && <Button onClick={props.on_retry}>重新检查并重试</Button>}
    </footer>
  </Dialog>;
});

function formatBytes(value: number): string { return value >= 1024 ** 2 ? `${(value / 1024 ** 2).toFixed(1)} MiB` : `${Math.round(value / 1024)} KiB`; }
function message(error: unknown): string { return error instanceof Error ? error.message : "插件操作失败，请重试。"; }
