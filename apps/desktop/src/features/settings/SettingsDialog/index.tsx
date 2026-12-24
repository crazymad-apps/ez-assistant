import { observer } from "mobx-react-lite";
import { useEffect, useRef, useState } from "react";
import { Dialog } from "../../../components/Dialog";
import { Icon, type IconName } from "../../../components/Icon";
import {
  gsap,
  MOTION_DURATION,
  MOTION_EASE,
  runMotion,
  useGSAP,
} from "../../../components/Motion";
import { PresenceBoundary } from "../../../components/Presence";
import { SessionActionDialog } from "../../sessions/SessionActionDialog";
import { useRootStore } from "../../../stores/RootStoreContext";
import type { SettingsPage } from "../../../stores/SettingsStore";
import { ModelsSettingsPage } from "./ModelsSettingsPage";
import { MemorySettingsPage } from "./MemorySettingsPage";
import { PermissionSettingsPage } from "./PermissionSettingsPage";
import { RuntimeSettingsPage } from "./RuntimeSettingsPage";
import { SkillSettingsPage } from "./SkillSettingsPage";
import { DeviceSettingsPage } from "./DeviceSettingsPage";
import { McpSettingsPage } from "./McpSettingsPage";
import { AgentSettingsPage } from "./AgentSettingsPage";
import { PluginSettingsPage } from "./PluginSettingsPage";
import { NotificationSettingsPage } from "./NotificationSettingsPage";
import { AppearanceSettingsPage } from "./AppearanceSettingsPage";
import { AboutSettingsPage } from "./AboutSettingsPage";
import styles from "./index.module.scss";

const pages: ReadonlyArray<{ id: SettingsPage; label: string; icon: IconName; keywords: string }> = [
  { id: "appearance", label: "外观", icon: "palette", keywords: "主题 配色 浅色 深色 字体 字号 强调色 moki appearance theme font" },
  { id: "notifications", label: "系统通知", icon: "bell", keywords: "提醒 消息 声音 notification alert" },
  { id: "runtime", label: "Runtime", icon: "terminal", keywords: "运行时 服务 连接 诊断 本地 端口 host runtime" },
  { id: "devices", label: "智能终端", icon: "device", keywords: "硬件 设备 语音 声纹 配对 device" },
  { id: "models", label: "模型", icon: "model", keywords: "供应商 api key 推理 llm model provider" },
  { id: "memory", label: "记忆", icon: "pin", keywords: "置顶 长期记忆 memory" },
  { id: "permissions", label: "权限", icon: "shield", keywords: "审批 规则 安全 命令 permission approval" },
  { id: "skills", label: "技能", icon: "folder", keywords: "工作流 skill" },
  { id: "mcp", label: "MCP", icon: "puzzle", keywords: "工具 服务 mcp server" },
  { id: "plugins", label: "插件", icon: "plugin", keywords: "扩展 安装 商店 plugin" },
  { id: "agents", label: "智能体", icon: "bot", keywords: "角色 助手 agent" },
  { id: "about", label: "关于", icon: "info", keywords: "版本 更新 许可 日志 反馈 about version moki" },
];

const runtime_pages: readonly SettingsPage[] = ["runtime", "runtime_connection", "host_access", "runtime_diagnostics", "runtime_local", "host_registration"];

export const SettingsDialog = observer(function SettingsDialog() {
  const store = useRootStore();
  const settings = store.settings;
  const close_button_ref = useRef<HTMLButtonElement>(null);
  const content_ref = useRef<HTMLDivElement>(null);
  const previous_page_ref = useRef<SettingsPage | null>(null);
  const [form_pending, setFormPending] = useState(false);
  const [form_dirty, setFormDirty] = useState(false);
  const [search_query, setSearchQuery] = useState("");
  const [mobile_nav_open, setMobileNavOpen] = useState(false);
  const [pending_navigation, setPendingNavigation] = useState<Readonly<
    { type: "close" } | { type: "page"; page: SettingsPage }
  > | null>(null);

  const normalized_query = search_query.trim().toLowerCase();
  const visible_pages = normalized_query
    ? pages.filter((page) =>
      page.label.toLowerCase().includes(normalized_query)
      || page.keywords.toLowerCase().includes(normalized_query),
    )
    : pages;

  useEffect(() => {
    if (!settings.is_open) {
      setSearchQuery("");
      setMobileNavOpen(false);
    }
  }, [settings.is_open]);

  useEffect(() => {
    if (settings.is_open && settings.page === "memory") {
      void store.memory_settings.load();
    }
  }, [settings.is_open, settings.page, store.memory_settings]);

  useGSAP(
    () => {
      if (!settings.is_open) {
        previous_page_ref.current = null;
        return;
      }
      const previous = previous_page_ref.current;
      previous_page_ref.current = settings.page;
      // 首次打开由 Dialog 自身呈现入场，仅在设置保持打开并切换页面时补间右侧内容。
      if (previous === null || previous === settings.page) return;
      return runMotion((reduced) => {
        if (reduced || !content_ref.current) return;
        gsap.fromTo(
          content_ref.current,
          { opacity: 0, y: 4 },
          {
            clearProps: "transform,opacity",
            duration: MOTION_DURATION.fast,
            ease: MOTION_EASE.enter,
            opacity: 1,
            overwrite: "auto",
            y: 0,
          },
        );
      }, content_ref);
    },
    { dependencies: [settings.is_open, settings.page], scope: content_ref },
  );

  function requestClose() {
    if (form_pending) return;
    if (form_dirty) {
      setPendingNavigation({ type: "close" });
      return;
    }
    setFormDirty(false);
    settings.close();
  }

  function selectPage(page: SettingsPage) {
    if (form_pending) return;
    if (form_dirty) {
      setPendingNavigation({ type: "page", page });
      return;
    }
    setFormDirty(false);
    setMobileNavOpen(false);
    settings.selectPage(page);
  }

  function confirmNavigation() {
    const navigation = pending_navigation;
    if (!navigation) return;
    setPendingNavigation(null);
    setFormDirty(false);
    setMobileNavOpen(false);
    if (navigation.type === "close") settings.close();
    else settings.selectPage(navigation.page);
  }

  const active_label = pages.find((page) =>
    page.id === "runtime" ? runtime_pages.includes(settings.page) : settings.page === page.id,
  )?.label ?? "设置";

  return (
    <>
    <Dialog
      aria_label="设置"
      dismissible={!form_pending}
      backdrop_class_name={styles.backdrop}
      dialog_class_name={styles.dialog}
      initial_focus_ref={close_button_ref}
      on_close={requestClose}
      open={settings.is_open}
    >
      <div className={styles.fullscreen_shell} data-mobile-nav-open={mobile_nav_open}>
        <div className={styles.mobile_bar} data-tauri-drag-region="deep">
          <button
            aria-expanded={mobile_nav_open}
            aria-label={mobile_nav_open ? "收起设置导航" : "展开设置导航"}
            className={styles.mobile_menu_button}
            onClick={() => setMobileNavOpen((open) => !open)}
            type="button"
          >
            <Icon name="sidebar-left" size={16} />
          </button>
          <span className={styles.mobile_bar_title}>{active_label}</span>
          <button
            className={styles.mobile_back_button}
            disabled={form_pending}
            onClick={requestClose}
            type="button"
          >
            <Icon name="chevron-left" size={15} />
            <span>返回应用</span>
          </button>
        </div>

        {mobile_nav_open && (
          <div
            aria-hidden="true"
            className={styles.mobile_scrim}
            onClick={() => setMobileNavOpen(false)}
          />
        )}

        <aside className={styles.sidebar_rail}>
          <div className={styles.sidebar_drag_space} data-tauri-drag-region="deep" />
          <div className={styles.sidebar_top}>
            <button
              aria-label="关闭设置"
              className={styles.back_button}
              disabled={form_pending}
              onClick={requestClose}
              ref={close_button_ref}
              title="返回应用 (Esc)"
              type="button"
            >
              <Icon name="chevron-left" size={16} />
              <span>返回应用</span>
            </button>
            <label className={styles.search_box}>
              <Icon name="search" size={14} />
              <input
                aria-label="搜索设置"
                onChange={(event) => setSearchQuery(event.target.value)}
                placeholder="搜索设置"
                type="search"
                value={search_query}
              />
            </label>
          </div>
          <span className={styles.nav_group_label}>设置</span>
          <nav aria-label="设置页面" className={styles.navigation}>
            {visible_pages.map((page) => (
              <button
                aria-current={(page.id === "runtime" ? runtime_pages.includes(settings.page) : settings.page === page.id) ? "page" : undefined}
                disabled={form_pending}
                key={page.id}
                onClick={() => selectPage(page.id)}
                type="button"
              >
                <Icon name={page.icon} size={16} />
                <span>{page.label}</span>
              </button>
            ))}
            {visible_pages.length === 0 && (
              <div className={styles.search_empty}>
                <p>未找到匹配的设置项</p>
                <button onClick={() => setSearchQuery("")} type="button">清空搜索</button>
              </div>
            )}
          </nav>
        </aside>

        <div className={styles.content_shell}>
          <div className={styles.content_drag_bar} data-tauri-drag-region="deep" />
          <div className={styles.content} ref={content_ref}>
            {settings.page === "appearance" && <AppearanceSettingsPage />}
            {runtime_pages.includes(settings.page) && <RuntimeSettingsPage onNavigate={selectPage} onDirtyChange={setFormDirty} onPendingChange={setFormPending} />}
            {settings.page === "notifications" && <NotificationSettingsPage />}
            {settings.page === "devices" && <DeviceSettingsPage />}
            {settings.page === "models" && (
              <ModelsSettingsPage onDirtyChange={setFormDirty} />
            )}
            {settings.page === "permissions" && (
              <PermissionSettingsPage onDirtyChange={setFormDirty} />
            )}
            {settings.page === "memory" && (
              <MemorySettingsPage onDirtyChange={setFormDirty} />
            )}
            {settings.page === "skills" && <SkillSettingsPage />}
            {settings.page === "mcp" && <McpSettingsPage onDirtyChange={setFormDirty} />}
            {settings.page === "plugins" && <PluginSettingsPage mode="settings" onDirtyChange={setFormDirty} />}
            {settings.page === "agents" && <AgentSettingsPage onDirtyChange={setFormDirty} />}
            {settings.page === "about" && <AboutSettingsPage onNavigate={selectPage} />}
          </div>
        </div>
      </div>
    </Dialog>
    <PresenceBoundary present={pending_navigation !== null}>
      {pending_navigation && (
        <SessionActionDialog
          confirm_label={pending_navigation.type === "close" ? "关闭设置" : "切换页面"}
          is_danger
          is_pending={false}
          on_cancel={() => setPendingNavigation(null)}
          on_confirm={confirmNavigation}
          title="放弃未保存的修改？"
        >
          <p>当前表单尚未保存，继续后这些修改将丢失。</p>
        </SessionActionDialog>
      )}
    </PresenceBoundary>
    </>
  );
});
