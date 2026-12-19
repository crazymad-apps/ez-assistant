import { isTauri } from "@tauri-apps/api/core";
import { observer } from "mobx-react-lite";
import { useEffect, useRef, useState, type ReactNode } from "react";
import { Icon } from "../../../components/Icon";
import {
  MokiCharacter,
  MokiWordmark,
  pickNextMokiGreeting,
  type MokiCharacterVariant,
  type MokiGreeting,
} from "../../../components/MokiBrand";
import {
  gsap,
  MOTION_DURATION,
  MOTION_EASE,
  runMotion,
  useGSAP,
} from "../../../components/Motion";
import {
  getDesktopPlatform,
  isDesktopWindowFullscreen,
  listenDesktopWindowFullscreen,
} from "../../../native-bridge/desktopLifecycle";
import { useOptionalAppearance } from "../../../stores/AppearanceContext";
import { DesktopWindowControls } from "../../desktop-lifecycle/DesktopWindowControls";
import { DotsBackground } from "./DotsBackground";
import styles from "./index.module.scss";

const DEFAULT_HERO_TITLE = "懂你，也办得到。";
const DEFAULT_HERO_SUBTITLE = "少一点交代，多一点默契。";

const BRAND_PILLARS = ["本地隐私执行", "跨端协同", "插件能力生态"] as const;

type RuntimeEntryLayoutProps = Readonly<{
  children: ReactNode;
  heading?: string;
  subtitle?: string;
  mascot_pose?: MokiCharacterVariant;
  mode_label?: string | null;
}>;

/** Desktop 连接与 Web 登录共用 55/45 Moki 分屏入口外壳；表单和连接状态由各自 children 承载。 */
export const RuntimeEntryLayout = observer(function RuntimeEntryLayout({
  children,
  heading = "登录 Moki",
  subtitle = "与你的工作搭子，接着往前。",
  mascot_pose = "wave",
  mode_label,
}: RuntimeEntryLayoutProps) {
  const page_ref = useRef<HTMLElement>(null);
  const appearance = useOptionalAppearance();
  const [custom_greeting, setCustomGreeting] = useState<MokiGreeting | null>(null);
  const [mascot_bounce, setMascotBounce] = useState(0);

  // 确保登录/入口首屏同样同步平台与 macOS 全屏状态，顶栏留白零错位。
  useEffect(() => {
    let active = true;
    let unlisten_fullscreen: (() => void) | undefined;
    const timers: number[] = [];

    const applyFullscreen = (fullscreen: boolean) => {
      if (!active) return;
      document.documentElement.dataset.windowFullscreen = fullscreen ? "true" : "false";
    };

    const syncFullscreen = () => {
      void isDesktopWindowFullscreen()
        .then(applyFullscreen)
        .catch(() => undefined);
    };

    const handleResize = () => {
      syncFullscreen();
      timers.push(window.setTimeout(syncFullscreen, 200));
      timers.push(window.setTimeout(syncFullscreen, 650));
    };

    void getDesktopPlatform()
      .then((platform) => {
        if (!active) return;
        document.documentElement.dataset.platform = platform;
        if (platform === "macos") {
          syncFullscreen();
          void listenDesktopWindowFullscreen(applyFullscreen)
            .then((unlisten) => {
              if (active) unlisten_fullscreen = unlisten;
              else unlisten();
            })
            .catch(() => undefined);
          window.addEventListener("resize", handleResize);
        }
      })
      .catch(() => undefined);

    return () => {
      active = false;
      unlisten_fullscreen?.();
      window.removeEventListener("resize", handleResize);
      for (const id of timers) window.clearTimeout(id);
    };
  }, []);

  useGSAP(
    () => runMotion((reduced) => {
      if (reduced) return;
      const timeline = gsap.timeline({ defaults: { ease: MOTION_EASE.emphasis } });
      timeline
        .from("[data-entry-hero]", {
          clearProps: "transform,opacity",
          duration: MOTION_DURATION.entrance,
          opacity: 0,
          y: 12,
        })
        .from(
          "[data-entry-brand]",
          {
            clearProps: "transform,opacity",
            duration: MOTION_DURATION.entrance,
            opacity: 0,
            y: 10,
          },
          "<0.05",
        )
        .from(
          "[data-entry-body]",
          {
            clearProps: "transform,opacity",
            duration: MOTION_DURATION.entrance,
            opacity: 0,
            y: 10,
          },
          "<0.07",
        );
    }, page_ref),
    { scope: page_ref },
  );

  // 状态切到连接中、选组织或错误拦截时优先反映真实状态姿势；默认常态尊重点击互动。
  const effective_pose = mascot_pose !== "wave" ? mascot_pose : (custom_greeting?.pose ?? "wave");
  const hero_title = custom_greeting ? `${custom_greeting.slogan}。` : DEFAULT_HERO_TITLE;
  const hero_subtitle = custom_greeting ? "懂你，也办得到。" : DEFAULT_HERO_SUBTITLE;

  const is_dark = appearance ? appearance.preset.color_mode === "dark" : false;

  function handleCycleMascot() {
    setCustomGreeting((prev) =>
      pickNextMokiGreeting(prev ?? { pose: effective_pose, slogan: "懂你，也办得到" }),
    );
    setMascotBounce((value) => value + 1);
  }

  function handleToggleTheme() {
    if (!appearance) return;
    appearance.setMode(is_dark ? "light" : "dark");
  }

  return (
    <main className={styles.page} data-runtime-entry ref={page_ref}>
      <div className={styles.dots_layer} aria-hidden="true">
        <DotsBackground />
      </div>

      <header
        className={styles.title_bar}
        data-native-window={isTauri()}
        data-tauri-drag-region
      >
        <div className={styles.title_meta} data-tauri-drag-region>
          <span data-tauri-drag-region>Moki</span>
          <small data-tauri-drag-region>v{__APP_VERSION__}</small>
        </div>
        <div className={styles.title_actions}>
          {appearance && (
            <button
              aria-label={is_dark ? "切换到浅色外观" : "切换到深色外观"}
              className={styles.theme_toggle}
              onClick={handleToggleTheme}
              title={is_dark ? "切换到浅色外观" : "切换到深色外观"}
              type="button"
            >
              <Icon name={is_dark ? "sun" : "moon"} size={15} />
              <span>{is_dark ? "浅色" : "深色"}</span>
            </button>
          )}
          <DesktopWindowControls />
        </div>
      </header>

      <div className={styles.split_shell}>
        {/* 左侧 55%：品牌与情绪舞台 */}
        <aside className={styles.brand_stage} aria-label="Moki 品牌介绍">
          <div className={styles.brand_hero} data-entry-hero>
            <button
              aria-label="切换 Moki 展示动作与标语"
              className={styles.mascot_stage}
              onClick={handleCycleMascot}
              title="点点 Moki 换个表情"
              type="button"
            >
              <MokiCharacter
                alt=""
                className={styles.mascot_image}
                key={`${mascot_bounce}:${effective_pose}`}
                size={168}
                variant={effective_pose}
              />
            </button>

            <div className={styles.hero_copy}>
              <h1 className={styles.hero_title}>{hero_title}</h1>
              <p className={styles.hero_subtitle}>{hero_subtitle}</p>
            </div>

            <ul className={styles.pillars} aria-label="核心特性">
              {BRAND_PILLARS.map((label) => (
                <li key={label}>{label}</li>
              ))}
            </ul>
          </div>
        </aside>

        {/* 右侧 45%：干净聚焦的认证与连接工作台 */}
        <section className={styles.action_stage} data-runtime-entry-content>
          <div aria-hidden="true" className={styles.action_spacer} />

          <div className={styles.action_card}>
            <header className={styles.action_header} data-entry-brand>
              <div className={styles.wordmark_row}>
                <MokiWordmark className={styles.wordmark} height={42} variant="standing" />
              </div>
              <div className={styles.header_copy}>
                <h2 className={styles.action_heading}>{heading}</h2>
                <p className={styles.action_subtitle}>{subtitle}</p>
              </div>
            </header>

            <div className={styles.action_body} data-entry-body>
              {children}
            </div>
          </div>

          <footer className={styles.action_footer}>
            <span>Moki · 莫器 v{__APP_VERSION__}</span>
            {mode_label && (
              <>
                <span aria-hidden="true" className={styles.footer_dot}>·</span>
                <span>{mode_label}</span>
              </>
            )}
          </footer>
        </section>
      </div>
    </main>
  );
});
