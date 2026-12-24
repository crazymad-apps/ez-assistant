import gsap from "gsap";
import { Flip } from "gsap/Flip";
import { useGSAP } from "@gsap/react";
import { createElement, useLayoutEffect, useRef, type ReactNode, type RefObject } from "react";
import { usePresence } from "../Presence";

// 在应用级模块顶层集中注册一次插件，避免在组件渲染周期内重复注册。
gsap.registerPlugin(useGSAP, Flip);

export { gsap, Flip, useGSAP };

/** 与 styles/tokens.scss 的 --ez-motion-* 时长基线对齐，保持克制且流畅。 */
export const MOTION_DURATION = {
  fast: 0.14,
  medium: 0.2,
  entrance: 0.26,
  dialog_enter: 0.24,
  dialog_exit: 0.16,
  ring: 0.36,
} as const;

export const MOTION_EASE = {
  enter: "power2.out",
  emphasis: "power3.out",
  spring: "back.out(1.22)",
  pop: "back.out(1.35)",
  exit: "power2.in",
} as const;

/**
 * 检查是否开启减少动态效果。
 * 在无 matchMedia 的 jsdom 测试环境下保守返回 true，避免阻塞同步交互与焦点断言。
 */
export function prefersReducedMotion(): boolean {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return true;
  }
  return window.matchMedia("(prefers-reduced-motion: reduce)").matches;
}

/**
 * 通过 gsap.matchMedia() 响应式订阅 prefers-reduced-motion，卸载时自动 revert。
 * 无 matchMedia 时直接按降级模式执行，保证单元测试与无障碍路径行为一致。
 */
export function runMotion(
  setup: (reduced: boolean) => void | (() => void),
  scope?: Element | RefObject<Element | null> | null,
): (() => void) | void {
  if (typeof window === "undefined" || typeof window.matchMedia !== "function") {
    return setup(true);
  }
  const mm = gsap.matchMedia();
  mm.add(
    {
      reduce_motion: "(prefers-reduced-motion: reduce)",
      standard_motion: "(prefers-reduced-motion: no-preference)",
    },
    (context) => {
      const reduced = Boolean(context.conditions?.reduce_motion);
      return setup(reduced);
    },
    scope ?? undefined,
  );
  return () => mm.revert();
}

type FlipIndicatorOptions = Readonly<{
  active_key: string;
  active_selector: string;
  container_ref: RefObject<HTMLElement | null>;
  indicator_ref: RefObject<HTMLElement | null>;
}>;

/**
 * 为分段选择器提供基于 GSAP Flip 的共享高亮滑块。
 * 首次定位与窗口缩放直接贴合目标按钮不补播入场；仅在 active_key 变更时播放平滑滑动，
 * 并在无真实布局几何（offsetWidth === 0，如 jsdom）时保持 CSS 静态回退样式。
 */
export function useFlipIndicator(options: FlipIndicatorOptions): void {
  const { active_key, active_selector, container_ref, indicator_ref } = options;
  const previous_key_ref = useRef<string | null>(null);
  const measured_ref = useRef(false);

  useLayoutEffect(() => {
    const container = container_ref.current;
    const indicator = indicator_ref.current;
    if (!container || !indicator) return;

    function applyBox(target: HTMLElement): boolean {
      const width = target.offsetWidth;
      const height = target.offsetHeight;
      if (width <= 0 || height <= 0) return false;
      indicator!.style.left = `${target.offsetLeft}px`;
      indicator!.style.top = `${target.offsetTop}px`;
      indicator!.style.width = `${width}px`;
      indicator!.style.height = `${height}px`;
      indicator!.style.opacity = "1";
      container!.dataset.indicatorReady = "true";
      return true;
    }

    const active = container.querySelector<HTMLElement>(active_selector);
    if (!active) {
      indicator.style.opacity = "0";
      delete container.dataset.indicatorReady;
      previous_key_ref.current = active_key;
      measured_ref.current = false;
      return;
    }

    const should_animate = measured_ref.current
      && previous_key_ref.current !== null
      && previous_key_ref.current !== active_key
      && !prefersReducedMotion();

    let flip_tween: gsap.core.Timeline | null = null;
    if (should_animate) {
      const state = Flip.getState(indicator);
      if (applyBox(active)) {
        flip_tween = Flip.from(state, {
          duration: MOTION_DURATION.medium,
          ease: MOTION_EASE.enter,
          overwrite: true,
          simple: true,
        });
      }
    } else {
      measured_ref.current = applyBox(active);
    }
    previous_key_ref.current = active_key;

    if (typeof ResizeObserver === "undefined") {
      return () => {
        flip_tween?.kill();
      };
    }

    const sync = () => {
      const current = container.querySelector<HTMLElement>(active_selector);
      if (!current) return;
      flip_tween?.kill();
      gsap.set(indicator, { clearProps: "transform" });
      measured_ref.current = applyBox(current);
    };

    const observer = new ResizeObserver(sync);
    observer.observe(container);
    observer.observe(active);
    return () => {
      flip_tween?.kill();
      observer.disconnect();
    };
  }, [active_key, active_selector, container_ref, indicator_ref]);
}

/**
 * 基于 GSAP 的平滑高度 + 透明度折叠容器；
 * 展开结束后清理内联高度以免动态内容被裁切，关闭时保留内容播完退场动画再卸载。
 */
export function GsapCollapse(props: Readonly<{
  children: ReactNode;
  class_name?: string;
  open: boolean;
}>) {
  const presence = usePresence(props.open, 180, { animate_initial: false });
  const container_ref = useRef<HTMLDivElement>(null);
  const retained_children_ref = useRef(props.children);
  const mounted_open_ref = useRef(props.open);
  const was_open_ref = useRef(props.open);

  if (props.open) retained_children_ref.current = props.children;

  useGSAP(
    () => {
      const node = container_ref.current;
      if (!node) return;
      const previous = was_open_ref.current;
      was_open_ref.current = props.open;

      // 首次挂载时本来就是展开状态，不补播入场动画。
      if (mounted_open_ref.current && props.open) {
        mounted_open_ref.current = false;
        return;
      }
      mounted_open_ref.current = false;
      if (previous === props.open) return;

      return runMotion((reduced) => {
        if (reduced) {
          gsap.set(node, { clearProps: "height,opacity,overflow,transform" });
          return;
        }
        if (props.open) {
          const target_height = node.scrollHeight;
          gsap.fromTo(
            node,
            { height: 0, opacity: 0, y: -4, overflow: "hidden" },
            {
              height: target_height,
              opacity: 1,
              y: 0,
              duration: 0.22,
              ease: MOTION_EASE.emphasis,
              overwrite: "auto",
              clearProps: "height,overflow,transform",
            },
          );
        } else {
          gsap.fromTo(
            node,
            { height: node.offsetHeight, opacity: 1, y: 0, overflow: "hidden" },
            {
              height: 0,
              opacity: 0,
              y: -4,
              duration: 0.16,
              ease: MOTION_EASE.exit,
              overwrite: "auto",
            },
          );
        }
      }, container_ref);
    },
    { dependencies: [props.open, presence.mounted], scope: container_ref },
  );

  if (!presence.mounted) return null;

  return createElement(
    "div",
    {
      "aria-hidden": presence.state === "exiting" ? true : undefined,
      className: props.class_name,
      inert: presence.state === "exiting" ? true : undefined,
      ref: container_ref,
    },
    props.open ? props.children : retained_children_ref.current,
  );
}
