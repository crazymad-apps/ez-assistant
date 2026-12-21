import { observer } from "mobx-react-lite";
import { useState, type FormEvent } from "react";
import { getAppBrand } from "../../../brand";
import { Button } from "../../../components/Button";
import { Icon } from "../../../components/Icon";
import type { MokiCharacterVariant } from "../../../components/MokiBrand";
import type { ApplicationConnectionStore } from "../ApplicationConnectionStore";
import { OrganizationLoginForm } from "../OrganizationLoginForm";
import { RuntimeEntryLayout } from "../RuntimeEntryLayout";
import styles from "./index.module.scss";

type WebLoginPageProps = {
  readonly connection: ApplicationConnectionStore;
};

export const WebLoginPage = observer(function WebLoginPage({
  connection,
}: WebLoginPageProps) {
  const [username, setUsername] = useState("");
  const [password, setPassword] = useState("");
  const [show_password, setShowPassword] = useState(false);

  async function submit(event: FormEvent) {
    event.preventDefault();
    const submitted = password;
    setPassword("");
    setShowPassword(false);
    await connection.login(submitted, username);
  }

  const brand = getAppBrand();
  let heading = `登录 ${brand.title}`;
  let subtitle = "与你的工作搭子，接着往前。";
  let mascot_pose: MokiCharacterVariant = "wave";

  if (connection.update_required) {
    heading = "升级服务后继续";
    subtitle = "当前 Host 版本需要更新以匹配工作空间。";
    mascot_pose = "question";
  } else if (connection.phase !== "login") {
    heading = `连接 ${brand.title}`;
    subtitle = "正在检查本机或远端 Runtime 状态…";
    mascot_pose = connection.error ? "question" : "thinking";
  } else if (connection.organization_selection) {
    heading = "选择工作组织";
    subtitle = "身份已验证，选择本次进入的企业空间。";
    mascot_pose = "present";
  } else if (connection.error) {
    mascot_pose = "question";
  } else if (connection.pending) {
    subtitle = "正在验证身份并进入工作空间…";
    mascot_pose = "thinking";
  }

  const mode_label = connection.mode === "enterprise" ? "企业模式" : "个人模式";

  return (
    <RuntimeEntryLayout
      heading={heading}
      mascot_pose={mascot_pose}
      mode_label={mode_label}
      subtitle={subtitle}
    >
      <section className={styles.login} aria-label="Host 登录">
        {connection.update_required ? <div className={styles.gate_card} role="status">
          <strong>需要更新后继续使用</strong>
          <p>请联系管理员更新服务。</p>
          <Button disabled={connection.pending} onClick={() => void connection.retryUpdateConnection()}>重新连接</Button>
        </div> : connection.phase !== "login" ? (
          <div className={styles.loading_card}>
            <p className={styles.loading} role="status">{connection.error ?? connection.progress ?? "正在连接 Runtime…"}</p>
            {connection.can_retry && connection.error && <Button disabled={connection.pending} onClick={() => void connection.retryInitialization()}>重试初始化</Button>}
          </div>
        ) : connection.organization_selection ? (
          <OrganizationLoginForm connection={connection} className={styles.form} />
        ) : (
          <form
            className={styles.form}
            onSubmit={(event) => void submit(event)}
          >
            {connection.mode === "enterprise" && <div className={styles.field}>
              <label htmlFor="host-username">企业账号</label>
              <input id="host-username" autoComplete="username" placeholder="输入企业账号" value={username} onChange={(event) => setUsername(event.target.value)} required />
            </div>}
            <div className={styles.field}>
              <label htmlFor="host-password">{connection.mode === "enterprise" ? "账号密码" : "访问密码"}</label>
              <div className={styles.password_field}>
                <input
                  autoComplete="current-password"
                  autoFocus
                  id="host-password"
                  onChange={(event) => setPassword(event.target.value)}
                  placeholder={connection.mode === "enterprise" ? "输入账号密码" : "输入 Host 密码"}
                  type={show_password ? "text" : "password"}
                  value={password}
                />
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
            </div>
            <Button
              className={styles.submit}
              disabled={connection.pending || !password.trim()}
              size="large"
              type="submit"
              variant="primary"
            >
              {connection.pending ? "连接中…" : "进入项目"}
              <span aria-hidden="true">→</span>
            </Button>
            <div className={styles.feedback} aria-live="polite">
              {connection.warning && <p className={styles.warning} role="status">{connection.warning}</p>}
              {connection.error && <p className={styles.error} role="alert">{connection.error}</p>}
            </div>
          </form>
        )}
      </section>
    </RuntimeEntryLayout>
  );
});
