import { useAppearance } from "../../../stores/AppearanceContext";
import { observer } from "mobx-react-lite";
import { Button } from "../../../components/Button";
import { Dialog } from "../../../components/Dialog";
import { Icon } from "../../../components/Icon";
import { InlineIconButton } from "../../../components/InlineIconButton";
import { MarkdownContent } from "../../../components/MarkdownContent";
import type { DesktopUpdateStore } from "../DesktopUpdateStore";
import styles from "./index.module.scss";

function formatBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(kb >= 100 ? 0 : 1)} KB`;
  const mb = kb / 1024;
  return `${mb.toFixed(mb >= 100 ? 0 : 1)} MB`;
}

export const DesktopUpdatePanel = observer(function DesktopUpdatePanel({
  store,
  collapse_on_download = false,
}: Readonly<{
  store: DesktopUpdateStore;
  collapse_on_download?: boolean;
}>) {
  const theme = useAppearance().preset;
  const state = store.snapshot;
  const error = store.command_error ?? state.error;
  const dismiss_label = state.required ? "关闭" : "稍后";
  const percent = store.progress_percent ?? 0;
  const has_notes = state.notes.trim().length > 0;
  const title = store.installing
    ? "正在更新"
    : store.downloading
      ? "正在下载更新"
      : state.phase === "failed"
        ? "更新未完成"
        : "有新版本可用";

  return (
    <Dialog
      open={store.open}
      on_close={() => store.hide()}
      dismissible={!store.installing}
      aria_labelledby="desktop-update-title"
      backdrop_class_name={styles.backdrop}
      dialog_class_name={styles.panel}
    >
      <header className={styles.header}>
        <span className={styles.header_badge} data-phase={state.phase} aria-hidden="true">
          <Icon name={store.installing ? "check" : "download"} size={18} />
        </span>
        <div className={styles.header_copy}>
          <div className={styles.title_row}>
            <h2 id="desktop-update-title">{title}</h2>
            {state.version && <span className={styles.version_badge}>v{state.version}</span>}
            {state.required && <span className={styles.required_badge}>必选更新</span>}
          </div>
          <p className={styles.subtitle}>
            当前版本 v{__APP_VERSION__}
            {state.version ? ` → 新版本 v${state.version}` : ""}
          </p>
        </div>
        {!store.installing && (
          <InlineIconButton
            className={styles.close_button}
            icon="x"
            label="关闭更新窗口"
            onClick={() => store.hide()}
          />
        )}
      </header>

      <div className={styles.body}>
        {has_notes && (
          <section className={styles.notes_card} aria-label="更新说明">
            <div className={styles.notes_header}>更新特性与说明</div>
            <div className={styles.notes_scroll}>
              <MarkdownContent theme={theme} text={state.notes} />
            </div>
          </section>
        )}

        {store.installing ? (
          <div className={styles.status_card} role="status">
            <span>正在完成更新，应用将自动重启…</span>
          </div>
        ) : store.downloading ? (
          <div className={styles.progress_card} role="status">
            <div className={styles.progress_meta}>
              <strong>正在下载更新 · {percent}%</strong>
              {state.total > 0 && (
                <span>
                  {formatBytes(state.received)} / {formatBytes(state.total)}
                </span>
              )}
            </div>
            <progress
              aria-label="更新下载进度"
              max={state.total || 1}
              value={state.received}
            />
            {collapse_on_download && !state.required && (
              <p className={styles.progress_hint}>可收起至后台继续使用，左下角环形图标会实时显示下载进度。</p>
            )}
          </div>
        ) : (
          <p className={styles.notice}>
            {state.stops_local_host
              ? "更新将重启应用，并中断本机正在运行的任务。请先保存手头的工作。"
              : "更新将重启应用。请先保存手头的工作。"}
          </p>
        )}

        {error && (
          <p className={styles.error} role="alert">
            {error}
          </p>
        )}
        {!state.available && !store.downloading && !store.installing && !error && (
          <p className={styles.notice}>暂时无法更新，请稍后重试。</p>
        )}
      </div>

      {!store.installing && (
        <footer className={styles.footer}>
          {store.downloading ? (
            <>
              <Button onClick={() => void store.cancel()}>取消下载</Button>
              <Button variant="primary" onClick={() => store.hide()}>
                {collapse_on_download && !state.required ? "后台下载" : "收起"}
              </Button>
            </>
          ) : (
            <>
              <Button onClick={() => store.hide()}>{dismiss_label}</Button>
              {state.available && (
                <Button
                  variant="primary"
                  disabled={store.operation_blocked}
                  onClick={() => void store.start({ collapse_on_start: collapse_on_download })}
                >
                  {state.phase === "failed" ? "重试更新" : "更新并重启"}
                </Button>
              )}
            </>
          )}
        </footer>
      )}
    </Dialog>
  );
});
