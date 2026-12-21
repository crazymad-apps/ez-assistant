import { isTauri } from "@tauri-apps/api/core";
import { observer } from "mobx-react-lite";
import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type FocusEvent,
  type FormEvent,
  type MouseEvent,
  type ReactNode,
} from "react";
import { getAppBrand } from "../../../brand";
import { BrandWordmark } from "../../../components/BrandMark";
import { Icon } from "../../../components/Icon";
import {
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
import { BrandLoginStage } from "./BrandLoginStage";
import { DotsBackground } from "./DotsBackground";
import { MokiLoginStage, type LoginFormMood } from "./MokiLoginStage";
import styles from "./index.module.scss";

const DEFAULT_HERO_TITLE = "懂你，也办得到。";
const DEFAULT_HERO_SUBTITLE = "少一点交代，多一点默契。";

type RuntimeEntryLayoutProps = Readonly<{
  children: ReactNode;
  heading?: string;
  subtitle?: string;
  mascot_pose?: MokiCharacterVariant;
  mode_label?: string | null;
}>;

function isPasswordFieldInput(el: EventTarget | null): el is HTMLInputElement {
  if (!(el instanceof HTMLInputElement)) return false;
  if (el.type === "password") return true;
  if (el.id === "runtime-password" || el.id === "host-password") return true;
  return (el.getAttribute("autocomplete") ?? "").includes("password");
}

function isTextualInput(el: EventTarget | null): el is HTMLInputElement | HTMLTextAreaElement {
  if (el instanceof HTMLTextAreaElement) return true;
  if (!(el instanceof HTMLInputElement)) return false;
  return el.type !== "checkbox" && el.type !== "radio" && el.type !== "button" && el.type !== "submit";
}

/** Desktop 连接与 Web 登录共用 55/45 分屏入口外壳；表单和连接状态由各自 children 承载。 */
export const RuntimeEntryLayout = observer(function RuntimeEntryLayout({
  children,
  heading,
  subtitle = "与你的工作搭子，接着往前。",
  mascot_pose = "wave",
  mode_label,
}: RuntimeEntryLayoutProps) {
  const brand = getAppBrand();
  const resolved_heading = heading ?? `登录 ${brand.title}`;
  const page_ref = useRef<HTMLElement>(null);
  const action_body_ref = useRef<HTMLDivElement>(null);
  const appearance = useOptionalAppearance();
  const [custom_greeting, setCustomGreeting] = useState<MokiGreeting | null>(null);
  const [mascot_bounce, setMascotBounce] = useState(0);
  const [form_mood, setFormMood] = useState<LoginFormMood>("idle");
  const [typing_progress, setTypingProgress] = useState(0);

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

  const syncMoodFromElement = useCallback((target: EventTarget | null) => {
    if (target instanceof Element && target.closest('button[aria-label="显示密码"], button[aria-label="隐藏密码"]')) {
      return;
    }
    if (isPasswordFieldInput(target)) {
      setFormMood(target.type === "password" ? "password-hidden" : "password-peek");
      return;
    }
    if (isTextualInput(target)) {
      setTypingProgress(Math.min(1, target.value.length / 22));
      setFormMood("typing");
      return;
    }
    setFormMood("idle");
  }, []);

  const handleActionFocus = useCallback(
    (event: FocusEvent<HTMLDivElement>) => {
      syncMoodFromElement(event.target);
    },
    [syncMoodFromElement],
  );

  const handleActionInput = useCallback(
    (event: FormEvent<HTMLDivElement>) => {
      syncMoodFromElement(event.target);
    },
    [syncMoodFromElement],
  );

  const handleActionBlur = useCallback((event: FocusEvent<HTMLDivElement>) => {
    const next = event.relatedTarget;
    if (next instanceof Node && action_body_ref.current?.contains(next)) {
      return;
    }
    setFormMood("idle");
  }, []);

  const handleActionClick = useCallback((event: MouseEvent<HTMLDivElement>) => {
    const target = event.target;
    if (!(target instanceof Element)) return;
    // 点击显示/隐藏密码按钮后，下一帧检查密码框实际 type，让 Moki 实时切换“捂眼 / 悄悄偷瞄”。
    const toggleBtn = target.closest('button[aria-label="显示密码"], button[aria-label="隐藏密码"]');
    if (!toggleBtn) return;
    requestAnimationFrame(() => {
      const container = action_body_ref.current;
      const pwdInput = container?.querySelector<HTMLInputElement>(
        '#runtime-password, #host-password, input[autocomplete*="password"]',
      );
      if (!pwdInput) return;
      setFormMood(pwdInput.type === "password" ? "password-hidden" : "password-peek");
    });
  }, []);

  const handleActionMouseOver = useCallback((event: MouseEvent<HTMLDivElement>) => {
    const target = event.target;
    if (!(target instanceof Element)) return;
    const submitBtn = target.closest<HTMLButtonElement>('button[type="submit"]');
    if (!submitBtn || submitBtn.disabled) return;
    setFormMood((current) =>
      current === "password-hidden" || current === "password-peek" ? current : "submit-hover",
    );
  }, []);

  const handleActionMouseOut = useCallback((event: MouseEvent<HTMLDivElement>) => {
    const target = event.target;
    if (!(target instanceof Element)) return;
    const submitBtn = target.closest<HTMLButtonElement>('button[type="submit"]');
    if (!submitBtn) return;
    const related = event.relatedTarget;
    if (related instanceof Node && submitBtn.contains(related)) return;
    setFormMood((current) => (current === "submit-hover" ? "idle" : current));
  }, []);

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
          <span data-tauri-drag-region>{brand.title}</span>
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
        {/* 左侧 55%：默认 Moki 使用活体骨骼舞台，自定义品牌展示配置的 Logo / 主视觉。 */}
        {brand.is_moki ? (
          <MokiLoginStage
            bounceSeed={mascot_bounce}
            formMood={form_mood}
            heroSubtitle={hero_subtitle}
            heroTitle={hero_title}
            isSystemPose={mascot_pose !== "wave"}
            onCycleMascot={handleCycleMascot}
            pose={effective_pose}
            typingProgress={typing_progress}
          />
        ) : (
          <BrandLoginStage
            brand={brand}
            heroSubtitle={DEFAULT_HERO_SUBTITLE}
            heroTitle={DEFAULT_HERO_TITLE}
          />
        )}

        {/* 右侧 45%：干净聚焦的认证与连接工作台 */}
        <section className={styles.action_stage} data-runtime-entry-content>
          <div aria-hidden="true" className={styles.action_spacer} />

          <div className={styles.action_card}>
            <header className={styles.action_header} data-entry-brand>
              <div className={styles.wordmark_row}>
                {brand.is_moki ? (
                  <button
                    aria-label="点击 Moki 标志与角色互动"
                    className={styles.wordmark_pill}
                    onClick={handleCycleMascot}
                    title="点一下，让左侧 Moki 翻跟头打招呼"
                    type="button"
                  >
                    <BrandWordmark className={styles.wordmark} height={42} variant="standing" />
                  </button>
                ) : (
                  <div className={styles.wordmark_static}>
                    <BrandWordmark className={styles.wordmark} height={36} variant="standing" />
                  </div>
                )}
              </div>
              <div className={styles.header_copy}>
                <h2 className={styles.action_heading}>{resolved_heading}</h2>
                <p className={styles.action_subtitle}>{subtitle}</p>
              </div>
            </header>

            <div
              className={styles.action_body}
              data-entry-body
              onBlurCapture={brand.is_moki ? handleActionBlur : undefined}
              onClickCapture={brand.is_moki ? handleActionClick : undefined}
              onFocusCapture={brand.is_moki ? handleActionFocus : undefined}
              onInputCapture={brand.is_moki ? handleActionInput : undefined}
              onMouseOutCapture={brand.is_moki ? handleActionMouseOut : undefined}
              onMouseOverCapture={brand.is_moki ? handleActionMouseOver : undefined}
              ref={action_body_ref}
            >
              {children}
            </div>
          </div>

          <footer className={styles.action_footer}>
            <span>{brand.display_name} v{__APP_VERSION__}</span>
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
