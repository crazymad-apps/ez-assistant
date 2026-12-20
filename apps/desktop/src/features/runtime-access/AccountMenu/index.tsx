import { FeedbackPanel } from "../../feedback-center/FeedbackPanel";
import { observer } from "mobx-react-lite";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "../../../components/DropdownMenu";
import { Icon } from "../../../components/Icon";
import { Tooltip } from "../../../components/Tooltip";
import type { DesktopUpdateStore } from "../../desktop-update";
import type { ApplicationConnectionStore } from "../ApplicationConnectionStore";
import { OrganizationMenu } from "./OrganizationMenu";
import styles from "./index.module.scss";

const RING_RADIUS = 13;
const RING_CIRCUMFERENCE = 2 * Math.PI * RING_RADIUS;

function formatUpdateBytes(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  const kb = bytes / 1024;
  if (kb < 1024) return `${kb.toFixed(kb >= 100 ? 0 : 1)} KB`;
  const mb = kb / 1024;
  return `${mb.toFixed(mb >= 100 ? 0 : 1)} MB`;
}

const FooterUpdateButton = observer(function FooterUpdateButton({ updates }: Readonly<{
  updates: DesktopUpdateStore;
}>) {
  if (!updates.visible) return null;
  const state = updates.snapshot;
  const percent = updates.progress_percent;
  const version_tag = state.version ? ` v${state.version}` : "";

  let label = `发现新版本${version_tag}，查看更新说明`;
  let tooltip = `有新版本${version_tag}可用，点击查看更新说明`;
  if (updates.downloading) {
    const progress_text = percent !== null ? `${percent}%` : "准备中";
    const bytes_text = state.total > 0
      ? `（${formatUpdateBytes(state.received)} / ${formatUpdateBytes(state.total)}）`
      : "";
    label = percent !== null ? `正在下载更新 ${percent}%，点击查看详情` : "正在下载更新，点击查看详情";
    tooltip = `正在下载更新 · ${progress_text}${bytes_text}，点击查看详情`;
  } else if (updates.installing) {
    label = "正在安装更新，查看进度";
    tooltip = "正在安装更新，应用即将自动重启…";
  } else if (state.phase === "failed") {
    label = "更新失败，点击查看或重试";
    tooltip = state.error ? `更新失败：${state.error}` : "更新失败，点击查看或重试";
  }

  const dash_offset = percent !== null
    ? RING_CIRCUMFERENCE * (1 - percent / 100)
    : RING_CIRCUMFERENCE * 0.72;

  return (
    <Tooltip content={tooltip}>
      <button
        type="button"
        className={styles.update_trigger}
        aria-label={label}
        data-phase={state.phase}
        data-indeterminate={updates.downloading && percent === null ? "true" : undefined}
        data-progress={updates.downloading && percent !== null ? percent : undefined}
        onClick={() => updates.show()}
      >
        {updates.downloading || updates.installing ? (
          <>
            <svg
              className={styles.progress_ring}
              viewBox="0 0 32 32"
              width={30}
              height={30}
              aria-hidden="true"
            >
              <circle className={styles.progress_track} cx={16} cy={16} r={RING_RADIUS} />
              <circle
                className={styles.progress_arc}
                cx={16}
                cy={16}
                r={RING_RADIUS}
                strokeDasharray={RING_CIRCUMFERENCE}
                strokeDashoffset={updates.installing ? 0 : dash_offset}
              />
            </svg>
            <span className={styles.progress_center} aria-hidden="true">
              {updates.installing ? (
                <Icon name="check" size={12} />
              ) : percent !== null ? (
                <span className={styles.progress_value}>{percent === 100 ? "100" : `${percent}%`}</span>
              ) : (
                <Icon name="download" size={12} />
              )}
            </span>
          </>
        ) : (
          <>
            <Icon name="download" size={16} />
            <span className={styles.update_dot} aria-hidden="true" />
          </>
        )}
      </button>
    </Tooltip>
  );
});

/** 改密进入独立表单；退出先确认任务中断影响。 */
export const AccountMenu = observer(function AccountMenu({ connection, sidebar = false }: Readonly<{
  connection: ApplicationConnectionStore;
  sidebar?: boolean;
}>) {
  const store = connection.current;
  const connected = store?.local_connection.state === "connected";
  const identity = connection.session?.identity;
  const organization = connection.phase === "workspace" ? identity : null;
  const connection_status = connected ? "Runtime 已连接" : "Runtime 未连接";
  const sidebar_menu_width = sidebar && store
    ? `calc(min(${store.navigation.left_sidebar_width}px, 100vw - 56px) - 24px)`
    : undefined;

  return <><div className={styles.account_footer} role="group" aria-label="当前账号">
    <DropdownMenu className={styles.account_root}>
      <DropdownMenuTrigger aria-label="账号与 Runtime" aria-description={connection_status} className={styles.account_trigger} disabled={connection.pending && connection.phase !== "workspace"} title={connection.account_label}>
        <span className={styles.avatar} aria-hidden="true"><Icon name="user" size={17} /></span>
        <span className={styles.account_copy}>
          <strong className={styles.account_name}>{connection.account_label}</strong>
          <small><i className={styles.status_dot} data-connected={connected} />{connection_status}</small>
        </span>
      </DropdownMenuTrigger>
      <DropdownMenuContent aria-label="账号菜单" align="start"
        className={`${styles.account_menu} ${sidebar ? styles.sidebar_account_menu : ""}`}
        style={sidebar_menu_width ? { width: sidebar_menu_width } : undefined}>
        <div className={styles.account_summary}>
          <div className={styles.summary_heading}><strong>{connection.account_label}</strong></div>
          {organization && <OrganizationMenu key={organization.organization_id} connection={connection} identity={organization} />}
        </div>
        {connection.phase === "workspace" && <DropdownMenuItem disabled={!store} onSelect={() => { if (connection.phase === "workspace") store?.settings.open(); }}><Icon name="settings" size={15} />设置</DropdownMenuItem>}
        {identity && store && <DropdownMenuItem disabled={!connected} onSelect={() => store.feedback_center.show()}><Icon name="message" size={15} />反馈中心</DropdownMenuItem>}
        {identity && <DropdownMenuItem disabled={connection.pending} onSelect={() => connection.showPassword()}><Icon name="shield" size={15} />修改密码</DropdownMenuItem>}
        {connection.desktop && <DropdownMenuItem disabled={connection.web_pending || !connected} onSelect={() => void connection.openWeb()}><Icon name="globe" size={15} />打开 Web 端</DropdownMenuItem>}
        {store && (store.local_connection.state === "disconnected" || store.local_connection.state === "component_mismatch" || store.local_connection.state === "runtime_stopped") && (
          <DropdownMenuItem onSelect={() => store.retryLocalConnection()}>重新连接</DropdownMenuItem>
        )}
        <DropdownMenuItem disabled={connection.pending} onSelect={() => connection.requestLogout()}><Icon name="logout" size={15} />退出登录</DropdownMenuItem>
      </DropdownMenuContent>
    </DropdownMenu>
    <FooterUpdateButton updates={connection.updates} />
  </div>{store && <FeedbackPanel key={connection.session?.login_context} store={store.feedback_center} />}</>;
});
