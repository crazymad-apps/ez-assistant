import { useCallback, useLayoutEffect, useRef, type RefObject } from "react";

import type { ConversationReadingPosition as ReadingPosition } from "../../../stores/NavigationStore";

type ScrollMetrics = {
  top: number;
  scroll_height: number;
  client_height: number;
};

type AnchorElement = {
  element: HTMLElement;
  doc_top: number;
};

const SCROLL_ANCHOR_SELECTOR = '[data-message-id], [data-scroll-anchor="true"]';

/** 消息列表与思考区域共用事件规则；意图由用户操作改变，布局只执行该意图。 */
export function useOutputFollow(options: {
  scroll: RefObject<HTMLDivElement | null>;
  content?: RefObject<HTMLDivElement | null>;
  identity: string;
  active: boolean;
  restore: () => ReadingPosition | undefined;
  save?: (position: ReadingPosition) => void;
  recoverAnchor?: (message_id: string) => Promise<boolean | "missing">;
  onUserScroll?: (node: HTMLDivElement) => void;
}) {
  const callbacks = useRef(options);
  callbacks.current = options;
  const following = useRef(true);
  const position = useRef<ReadingPosition>({ following: true, top: 0 });
  const anchor_element = useRef<AnchorElement | null>(null);
  const metrics = useRef<ScrollMetrics>({ top: 0, scroll_height: 0, client_height: 0 });
  const expected_top = useRef<number | null>(null);
  const user_scroll = useRef(false);
  const recovery = useRef<{ identity: string; message_id: string } | null>(null);

  const remember = useCallback(() => {
    const node = callbacks.current.scroll.current;
    if (!node) return;
    if (recovery.current) return;
    const next = readPosition(node, following.current);
    position.current = next.position;
    anchor_element.current = next.anchor_element;
    metrics.current = readMetrics(node);
    callbacks.current.save?.(position.current);
  }, []);

  const setTop = useCallback((node: HTMLDivElement, top: number) => {
    const max_top = Math.max(0, node.scrollHeight - node.clientHeight);
    const clamped = Math.max(0, Math.min(top, max_top));
    // 无实质位移时不重复写 scrollTop，避免打断 WKWebView 惯性滚动或残留过期 expected_top。
    if (Math.abs(clamped - node.scrollTop) < 0.5) {
      metrics.current = readMetrics(node);
      return;
    }
    node.scrollTop = clamped;
    expected_top.current = node.scrollTop;
    metrics.current = readMetrics(node);
  }, []);

  const compensateAboveAnchorShift = useCallback((node: HTMLDivElement, prev: ScrollMetrics): boolean => {
    const current = anchor_element.current;
    if (!current || !node.contains(current.element)) return false;
    const rect = current.element.getBoundingClientRect();
    if (!hasVisibleBox(rect)) return false;
    // 用元素在滚动内容内的绝对坐标差 (docTop_now - docTop_prev) 精确剥离“锚点上方高度变化”
    // 与“用户自身上下滚动 / 惯性滑行”，避免改写 scrollTop 时吞掉用户位移或漏补上方跳变。
    const current_doc_top = node.scrollTop + rect.top - node.getBoundingClientRect().top;
    const layout_shift = current_doc_top - current.doc_top;
    const layout_changed = node.scrollHeight !== prev.scroll_height || node.clientHeight !== prev.client_height;
    // Retina 屏幕下 scrollTop 取整与 getBoundingClientRect 小数精度可产生 <=1px 误差；
    // 无容器尺寸变化时提高阈值，避免纯惯性滚动期间误写 scrollTop 打断原生动量。
    const threshold = layout_changed ? 1 : 2;
    if (Math.abs(layout_shift) < threshold) return false;
    setTop(node, node.scrollTop + layout_shift);
    return true;
  }, [setTop]);

  const align = useCallback((force = false) => {
    const node = callbacks.current.scroll.current;
    if (!node || !callbacks.current.active) return;
    const prev = metrics.current;
    const untracked = !force ? detectUntrackedUserScroll(node, prev) : null;
    if (untracked?.scrolled_up) {
      following.current = false;
      recovery.current = null;
    }
    if (following.current) {
      setTop(node, node.scrollHeight);
      remember();
      return;
    }
    if (anchor_element.current && node.contains(anchor_element.current.element)) {
      const compensated = compensateAboveAnchorShift(node, prev);
      if (untracked && untracked.delta_top > 0.5) {
        const max_top = Math.max(0, node.scrollHeight - node.clientHeight);
        if (max_top - node.scrollTop <= 24) {
          following.current = true;
          setTop(node, node.scrollHeight);
          remember();
          return;
        }
      }
      if (
        !compensated
        && !force
        && !untracked
        && node.scrollHeight === prev.scroll_height
        && node.clientHeight === prev.client_height
      ) {
        return;
      }
      remember();
      return;
    }
    if (untracked && untracked.delta_top > 0.5) {
      const max_top = Math.max(0, node.scrollHeight - node.clientHeight);
      if (max_top - node.scrollTop <= 24) {
        following.current = true;
        setTop(node, node.scrollHeight);
        remember();
        return;
      }
    }
    if (position.current.anchor) {
      const anchor = findAnchor(node, position.current.anchor.message_id);
      if (anchor) {
        setTop(node, node.scrollTop + anchor.getBoundingClientRect().top
          - node.getBoundingClientRect().top - position.current.anchor.offset);
      } else if (callbacks.current.recoverAnchor) {
        if (!recovery.current) {
          const pending = { identity: callbacks.current.identity, message_id: position.current.anchor.message_id };
          recovery.current = pending;
          void callbacks.current.recoverAnchor(pending.message_id).then((loaded) => {
            if (recovery.current !== pending || callbacks.current.identity !== pending.identity) return;
            requestAnimationFrame(() => {
              if (recovery.current !== pending || callbacks.current.identity !== pending.identity) return;
              recovery.current = null;
              if (loaded === "missing") {
                following.current = true;
                position.current = { following: true, top: 0 };
                anchor_element.current = null;
              } else if (!loaded || !findAnchor(node, pending.message_id)) {
                position.current = { following: false, top: node.scrollTop };
                anchor_element.current = null;
              }
              align(true);
            });
          }).catch(() => {
            if (recovery.current !== pending) return;
            recovery.current = null;
            position.current = { following: false, top: node.scrollTop };
            anchor_element.current = null;
            remember();
          });
        }
        return;
      }
    }
    if (
      !force
      && !untracked
      && node.scrollHeight === prev.scroll_height
      && node.clientHeight === prev.client_height
    ) {
      return;
    }
    remember();
  }, [compensateAboveAnchorShift, remember, setTop]);

  const pause = useCallback(() => {
    following.current = false;
    remember();
  }, [remember]);

  const bottom = useCallback(() => {
    following.current = true;
    recovery.current = null;
    anchor_element.current = null;
    user_scroll.current = false;
    align(true);
  }, [align]);

  useLayoutEffect(() => {
    const node = options.scroll.current;
    if (!node || !options.active) return;
    recovery.current = null;
    const restored = callbacks.current.restore();
    following.current = restored?.following ?? true;
    position.current = restored ?? { following: true, top: 0 };
    anchor_element.current = null;
    user_scroll.current = false;
    setTop(node, restored?.top ?? node.scrollHeight);
    align(true);
    let timer: ReturnType<typeof setTimeout> | undefined;
    let touch_y: number | null = null;
    const markUser = (up: boolean) => {
      if (recovery.current) {
        recovery.current = null;
        const current = readPosition(node, false);
        position.current = current.position;
        anchor_element.current = current.anchor_element;
      }
      user_scroll.current = true;
      expected_top.current = null;
      if (up) following.current = false;
      if (timer) clearTimeout(timer);
      timer = setTimeout(() => { user_scroll.current = false; }, 250);
    };
    const owns = (target: EventTarget | null, delta: number) => {
      const nested = target instanceof Element ? target.closest<HTMLElement>("[data-output-scroll]") : null;
      if (!nested || nested === node) return true;
      // 内部还有空间时由内部消费；实际到边界后允许浏览器滚动外层。
      return delta < 0 ? nested.scrollTop <= 0
        : nested.scrollTop + nested.clientHeight >= nested.scrollHeight - 1;
    };
    const wheel = (event: WheelEvent) => {
      if (event.deltaY && owns(event.target, event.deltaY)) {
        markUser(event.deltaY < 0);
        if (event.deltaY < 0 && node.scrollTop === 0) callbacks.current.onUserScroll?.(node);
      }
    };
    const touchStart = (event: TouchEvent) => { touch_y = event.touches[0]?.clientY ?? null; };
    const touchMove = (event: TouchEvent) => {
      const y = event.touches[0]?.clientY;
      if (y === undefined || touch_y === null) return;
      const delta = touch_y - y;
      if (owns(event.target, delta)) markUser(delta < 0);
      touch_y = y;
    };
    const key = (event: KeyboardEvent) => {
      if (event.defaultPrevented) return;
      if (event.target instanceof Element && event.target.closest("input,textarea,[contenteditable=true]")) return;
      // End 表达的是回到底部；原生平滑滚动的旧目标可能被持续输出甩开。
      if (event.key === "End" && owns(event.target, 1)) {
        event.preventDefault();
        bottom();
        return;
      }
      const up = ["ArrowUp", "PageUp", "Home"].includes(event.key) || (event.key === " " && event.shiftKey);
      const down = ["ArrowDown", "PageDown", "End", " "].includes(event.key);
      if ((up || down) && owns(event.target, up ? -1 : 1)) markUser(up);
    };
    const pointer = (event: PointerEvent) => {
      if (event.target === node) markUser(false);
    };
    const scroll = () => {
      const programmatic = expected_top.current !== null && Math.abs(node.scrollTop - expected_top.current) < 1;
      const prev = metrics.current;
      const delta_top = node.scrollTop - prev.top;
      const max_top = Math.max(0, node.scrollHeight - node.clientHeight);
      const at_bottom_edge = node.scrollTop >= max_top - 1;
      const untracked = !programmatic && !user_scroll.current ? detectUntrackedUserScroll(node, prev) : null;
      // 鼠标位于内嵌沙箱 iframe 上滚轮上滑时，wheel 不会跨 iframe 冒泡，但原生滚动链会触发外层 scroll。
      const is_user_scroll = !programmatic && (user_scroll.current || untracked !== null);
      expected_top.current = null;
      if (is_user_scroll) {
        const scrolled_up = delta_top < -0.5 && !at_bottom_edge;
        if (scrolled_up) following.current = false;
        markUser(!following.current);
        // 浏览器渲染管线中 scroll 事件先于 ResizeObserver 派发；若本帧内锚点上方有异步高度变化
        // （卡片挂载/缩放、图片解码、历史分页），必须先按 doc_top 差值补偿再 remember()，
        // 否则新坐标会被直接覆盖，导致上方跳变表现为滚轮突然加速跳屏。
        const compensated = !following.current && compensateAboveAnchorShift(node, prev);
        if (!following.current && !scrolled_up) {
          const next_max_top = Math.max(0, node.scrollHeight - node.clientHeight);
          const distance = next_max_top - node.scrollTop;
          const next_at_bottom = node.scrollTop >= next_max_top - 1;
          if (distance <= 24 && (delta_top > 0.5 || (!compensated && next_at_bottom))) {
            following.current = true;
          }
        }
        remember();
        callbacks.current.onUserScroll?.(node);
        return;
      }
      if (programmatic) {
        if (!following.current) compensateAboveAnchorShift(node, prev);
        remember();
        return;
      }
      align();
    };
    node.dataset.outputScroll = "true";
    node.addEventListener("wheel", wheel, { passive: true });
    node.addEventListener("touchstart", touchStart, { passive: true });
    node.addEventListener("touchmove", touchMove, { passive: true });
    node.addEventListener("keydown", key);
    node.addEventListener("pointerdown", pointer);
    node.addEventListener("scroll", scroll);
    const resize = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => align());
    resize?.observe(node);
    const content = options.content?.current ?? node.firstElementChild;
    if (content) resize?.observe(content);
    return () => {
      recovery.current = null;
      if (timer) clearTimeout(timer);
      resize?.disconnect();
      node.removeEventListener("wheel", wheel);
      node.removeEventListener("touchstart", touchStart);
      node.removeEventListener("touchmove", touchMove);
      node.removeEventListener("keydown", key);
      node.removeEventListener("pointerdown", pointer);
      node.removeEventListener("scroll", scroll);
    };
  }, [options.identity, options.active, options.scroll, options.content, align, bottom, compensateAboveAnchorShift, remember, setTop]);

  // React 已提交新布局；沿用更新前的锚点，不能先按新尺寸覆盖阅读意图。
  useLayoutEffect(() => {
    align();
  });
  return { following, pause, bottom, remember };
}

function readMetrics(node: HTMLDivElement): ScrollMetrics {
  return {
    top: node.scrollTop,
    scroll_height: node.scrollHeight,
    client_height: node.clientHeight,
  };
}

function detectUntrackedUserScroll(node: HTMLDivElement, prev: ScrollMetrics): {
  delta_top: number;
  scrolled_up: boolean;
  max_top: number;
} | null {
  const delta_top = node.scrollTop - prev.top;
  if (Math.abs(delta_top) < 0.5) return null;
  const max_top = Math.max(0, node.scrollHeight - node.clientHeight);
  const layout_changed = node.scrollHeight !== prev.scroll_height || node.clientHeight !== prev.client_height;
  // 布局收缩导致浏览器把 scrollTop 夹紧到新底部时，不视为用户反向滚动。
  if (layout_changed && Math.abs(node.scrollTop - max_top) <= 1) return null;
  const at_bottom_edge = node.scrollTop >= max_top - 1;
  return {
    delta_top,
    scrolled_up: delta_top < -0.5 && !at_bottom_edge,
    max_top,
  };
}

function hasVisibleBox(rect: DOMRect): boolean {
  return rect.bottom !== rect.top || rect.height > 0 || rect.width > 0;
}

function findAnchor(node: HTMLElement, message_id: string): HTMLElement | undefined {
  return [...node.querySelectorAll<HTMLElement>("[data-message-id]")]
    .find((item) => item.dataset.messageId === message_id);
}

function readPosition(node: HTMLElement, following: boolean): {
  position: ReadingPosition;
  anchor_element: AnchorElement | null;
} {
  const container_rect = node.getBoundingClientRect();
  const top = container_rect.top;
  const viewport_bottom = top + (node.clientHeight || container_rect.height);
  const candidates = [...node.querySelectorAll<HTMLElement>(SCROLL_ANCHOR_SELECTOR)];
  // 优先锚定真实处于当前视口内的最顶元素（含内嵌卡片与轮次头部），
  // 防止只查 data-message-id 时落到卡片下方的回复段，导致卡片加载撑高时把屏幕整段向前推。
  const visible = candidates.find((item) => {
    const rect = item.getBoundingClientRect();
    return hasVisibleBox(rect) && rect.bottom > top + 1 && (viewport_bottom <= top || rect.top < viewport_bottom);
  }) ?? candidates.find((item) => {
    const rect = item.getBoundingClientRect();
    return hasVisibleBox(rect) && rect.bottom > top + 1;
  });
  const visible_message = visible?.dataset.messageId
    ? visible
    : [...node.querySelectorAll<HTMLElement>("[data-message-id]")]
      .find((item) => {
        const rect = item.getBoundingClientRect();
        return hasVisibleBox(rect) && rect.bottom > top + 1;
      });
  const message_id = visible_message?.dataset.messageId;
  const canonical = message_id ? findAnchor(node, message_id) ?? visible_message : undefined;
  return {
    position: {
      following,
      top: node.scrollTop,
      ...(message_id && canonical ? {
        anchor: {
          message_id,
          offset: canonical.getBoundingClientRect().top - top,
        },
      } : {}),
    },
    anchor_element: visible
      ? {
          element: visible,
          doc_top: node.scrollTop + visible.getBoundingClientRect().top - top,
        }
      : null,
  };
}
