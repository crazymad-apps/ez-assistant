import { Checkbox } from "../../../components/Checkbox";
import { useRef, useState, useEffect } from "react";
import { observer } from "mobx-react-lite";
import { Button } from "../../../components/Button";
import { Icon } from "../../../components/Icon";
import {
  gsap,
  MOTION_EASE,
  runMotion,
  useFlipIndicator,
  useGSAP,
} from "../../../components/Motion";
import { getDesktopPlatform } from "../../../native-bridge/desktopLifecycle";
import { rememberedRuntimePassword } from "../../../native-bridge/runtimeConnection";
import type { ApplicationConnectionStore } from "../ApplicationConnectionStore";
import { OrganizationLoginForm } from "../OrganizationLoginForm";
import styles from "./index.module.scss";

export const RuntimeConnectionForm = observer(function RuntimeConnectionForm({ connection, settings = false }: Readonly<{ connection: ApplicationConnectionStore; settings?: boolean }>) {
  const [origin, setOrigin] = useState(connection.address);
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [show_password, setShowPassword] = useState(false);
  const [remember, setRemember] = useState(false);
  const [keychain, setKeychain] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const read_owner = useRef(0);
  const form_ref = useRef<HTMLFormElement>(null);
  const selector_ref = useRef<HTMLDivElement>(null);
  const selector_indicator_ref = useRef<HTMLSpanElement>(null);
  const target_ref = useRef<HTMLDivElement>(null);
  const previous_target_ref = useRef(connection.target);
  const focus_restored = useRef(false);
  const current = connection.current?.connection;
  const local_failed = connection.target === "local" && connection.local_state === "failed";
  const local_upgrade = connection.target === "local" && connection.local_state === "upgrade_required";
  const update_required = connection.update_required;
  const error = connection.error || (local_failed || local_upgrade ? connection.local_error : null);
  let normalized_origin = "";
  try { normalized_origin = new URL(origin.trim()).origin; } catch { /* 表单尚未填完。 */ }
  // 企业模式可在同一 Host 切换账号，不能仅因地址相同禁用提交。
  const already_connected = settings && connection.mode !== "enterprise" && current?.state === "connected"
    && connection.target === connection.connected_target
    && (connection.target === "local" || normalized_origin === current.address);
  const missing_credentials = connection.mode === "enterprise" && (!username.trim() || !password);
  const submit_disabled = update_required || connection.updates.downloading || connection.updates.installing || connection.pending || connection.login_options_busy || (connection.target === "local" && connection.local_state === "starting")
    || (!local_upgrade && (already_connected || missing_credentials || (connection.target === "remote" && (!origin.trim() || !password))));
  let submit_label = connection.target === "local" ? "进入项目" : "连接 Runtime";
  if (settings) submit_label = connection.mode === "enterprise" ? "确认切换" : "切换 Runtime";
  if (already_connected) submit_label = "当前连接";
  if (local_upgrade) submit_label = "更新并重启";
  if (connection.pending) submit_label = current?.error_message ?? connection.progress;
  let local_label = "本机 Runtime 启动失败";
  let local_status_tone: "ready" | "starting" | "upgrade" | "failed" = "failed";
  if (connection.local_state === "ready") {
    local_label = "本机 Runtime 可连接";
    local_status_tone = "ready";
  }
  if (connection.local_state === "starting") {
    local_label = "正在启动 Runtime，首次更新可能需要几分钟…";
    local_status_tone = "starting";
  }
  if (local_upgrade) {
    local_label = "本机 Runtime 待更新";
    local_status_tone = "upgrade";
  }
  useEffect(() => { let active = true; void getDesktopPlatform().then((platform) => { if (active) setKeychain(platform === "macos"); }); return () => { active = false; read_owner.current += 1; }; }, []);
  useEffect(() => { setOrigin(connection.address); }, [connection.address]);
  useEffect(() => { read_owner.current += 1; setPassword(""); setShowPassword(false); setUsername(""); setRemember(false); }, [connection.credentials_epoch]);
  useEffect(() => {
    focus_restored.current = false;
  }, [connection.login_options_notice, connection.credentials_epoch]);
  useEffect(() => {
    if (settings || !connection.login_options_notice || focus_restored.current || (connection.mode === "personal" && submit_disabled)) return;
    const frame = requestAnimationFrame(() => {
      const form = form_ref.current;
      const target = form?.querySelector<HTMLElement>(connection.mode === "enterprise" ? "#runtime-username" : 'button[type="submit"]');
      if (!form || !target) return;
      // 每次应用登录选项只恢复一次焦点；输入和连接状态变化不能抢走用户的焦点。
      focus_restored.current = true;
      if (!form.contains(document.activeElement)) target.focus();
    });
    return () => cancelAnimationFrame(frame);
  }, [connection.login_options_notice, connection.credentials_epoch, connection.mode, submit_disabled, settings]);
  async function readPassword() {
    if (!keychain || password || !origin.trim()) return;
    const owner = ++read_owner.current;
    try {
      const value = await rememberedRuntimePassword(origin);
      if (owner !== read_owner.current) return;
      if (value) { setPassword(value); setRemember(true); }
    } catch { if (owner === read_owner.current) setNotice("未能读取记住的密码，请手动输入。"); }
  }
  useFlipIndicator({
    active_key: connection.organization_selection ? "" : connection.target,
    active_selector: 'button[aria-pressed="true"]',
    container_ref: selector_ref,
    indicator_ref: selector_indicator_ref,
  });

  useGSAP(
    () => {
      if (previous_target_ref.current === connection.target) return;
      previous_target_ref.current = connection.target;
      return runMotion((reduced) => {
        if (reduced || !target_ref.current) return;
        gsap.fromTo(
          target_ref.current,
          { opacity: 0, y: 6 },
          {
            clearProps: "transform,opacity",
            duration: 0.18,
            ease: MOTION_EASE.enter,
            opacity: 1,
            overwrite: "auto",
            y: 0,
          },
        );
      }, target_ref);
    },
    { dependencies: [connection.target], scope: target_ref },
  );

  if (connection.organization_selection) {
    return <OrganizationLoginForm connection={connection} className={styles.form} />;
  }
  return <form ref={form_ref} className={styles.form} onSubmit={(event) => {
    event.preventDefault();
    if (submit_disabled) return;
    read_owner.current += 1;
    setShowPassword(false);
    if (local_upgrade) { void connection.upgradeAndRestoreLocal().catch(() => undefined); return; }
    if (connection.mode === "enterprise") setPassword("");
    void connection.connectDesktop(connection.target === "local" ? null : origin.trim(), password, remember, username);
  }}>
    <div className={styles.selector} ref={selector_ref} role="group" aria-label="Runtime 目标">
      <span aria-hidden="true" className={styles.selector_indicator} ref={selector_indicator_ref} />
      <button type="button" disabled={connection.updates.installing || connection.login_options_busy} aria-pressed={connection.target === "local"} onClick={() => connection.chooseTarget("local")}><Icon name="terminal" size={16} />本机 Runtime</button>
      <button type="button" disabled={connection.updates.installing || connection.login_options_busy} aria-pressed={connection.target === "remote"} onClick={() => connection.chooseTarget("remote")}><Icon name="globe" size={16} />其他 Runtime</button>
    </div>
    <div className={styles.target} ref={target_ref}>
      {connection.target === "local" ? <div className={styles.local}>
        <span className={styles.device}><Icon name="terminal" size={20} /></span>
        <div className={styles.local_copy}>
          <div className={styles.local_heading}>
            <strong>这台电脑</strong>
            <span className={styles.mode_pill}>{connection.mode === "enterprise" ? "企业模式" : "个人模式"}</span>
          </div>
          <p><span className={styles.status} data-ready={connection.local_state === "ready"} data-state={local_status_tone} />{local_label}</p>
        </div>
        {!settings && connection.desktop && connection.phase !== "workspace" && <Button className={styles.options} variant="text" disabled={connection.pending} onClick={() => void connection.openLoginOptions()}><Icon name="settings" size={15} />登录选项</Button>}
      </div> : <div className={styles.remote}>
        <label htmlFor="runtime-origin">Host 地址</label>
        <input disabled={connection.updates.installing || connection.login_options_busy} id="runtime-origin" autoComplete="url" placeholder="http://192.168.1.20:7240" value={origin} onBlur={() => { void connection.discoverTarget(origin); void readPassword(); }} onChange={(event) => { read_owner.current += 1; setOrigin(event.target.value); setPassword(""); setShowPassword(false); setRemember(false); setNotice(null); }} required />
      </div>}
      {!settings && connection.login_options_notice && <p className={styles.status_banner} role="status">{connection.login_options_notice}</p>}
      {!update_required && !local_upgrade && (connection.target === "remote" || connection.mode === "enterprise") && <div className={styles.remote}>
        {connection.mode === "enterprise" && <><label htmlFor="runtime-username">企业账号</label><input id="runtime-username" autoComplete="username" placeholder="输入企业账号" value={username} onChange={(event) => setUsername(event.target.value)} required /></>}
        <label htmlFor="runtime-password">{connection.mode === "enterprise" ? "账号密码" : "访问密码"}</label>
        <div className={styles.password_field}>
          <input placeholder="请输入" id="runtime-password" type={show_password ? "text" : "password"} autoComplete="off" value={password} onChange={(event) => { read_owner.current += 1; setPassword(event.target.value); }} required />
          <button
            aria-label={show_password ? "隐藏密码" : "显示密码"}
            aria-pressed={show_password}
            className={styles.password_toggle}
            onClick={() => setShowPassword((value) => !value)}
            tabIndex={-1}
            type="button"
          >
            <Icon name={show_password ? "eye-off" : "eye"} size={16} />
          </button>
        </div>
        {keychain && connection.mode !== "enterprise" && connection.target === "remote" && <label className={styles.remember}><Checkbox checked={remember} onChange={(event) => setRemember(event.target.checked)} />记住密码</label>}
      </div>}
    </div>
    {update_required && <div className={styles.update} role="status">
      {!connection.updates.visible && <p>暂时无法更新，请稍后重试。</p>}
      {connection.updates.visible && <Button variant="primary" size="large" onClick={() => connection.updates.show()}>{connection.updates.installing ? "正在更新" : connection.updates.downloading ? "查看更新进度" : connection.updates.snapshot.available ? "更新并重启" : "查看更新状态"}</Button>}
      {!connection.updates.downloading && !connection.updates.installing && <Button disabled={connection.pending} onClick={() => void connection.retryUpdateConnection()}>重新连接</Button>}
    </div>}
    {!update_required && connection.can_retry && connection.error && <Button disabled={connection.pending} onClick={() => void connection.retryInitialization()}>重试初始化</Button>}
    {settings && <p className={styles.hint}>切换将丢弃未发送草稿，并关闭当前客户端的临时资源。</p>}
    {!update_required && <Button className={styles.submit} size="large" variant="primary" type="submit" disabled={submit_disabled}>{submit_label}<span aria-hidden="true">→</span></Button>}
    <div className={styles.feedback} aria-live="polite">
      {!update_required && error && <p className={styles.error} role="alert">{error}</p>}
      {!update_required && local_failed && <Button size="small" disabled={Boolean(connection.login_options)} onClick={() => void connection.startLocal().catch(() => undefined)}>重试启动</Button>}
      {!update_required && notice && <p className={styles.notice_text}>{notice}</p>}
      {!update_required && connection.warning && <p className={styles.notice_text}>{connection.warning}</p>}
    </div>
  </form>;
});
