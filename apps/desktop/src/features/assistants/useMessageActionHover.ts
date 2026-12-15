import { useEffect, type RefObject } from 'react';
import styles from './assistant.module.scss';

/**
 * 消息操作条（复制、引用）跟随实际命中的气泡或卡片显示：指针悬停的那一条标 `data-pointer-actions`，
 * 键盘操作时改为聚焦的那一条。切窗后 WebView 可能仍保留旧的 :hover 和焦点，因此不依赖 :hover。
 * 私聊与群聊共用；监听随组件卸载解除。
 */
export function useMessageActionHover(log: RefObject<HTMLDivElement | null>) {
  useEffect(() => {
    const viewport = log.current;
    if (!viewport) return;
    let hovered: HTMLElement | null = null;
    const clearHover = () => {
      hovered?.removeAttribute('data-pointer-actions');
      hovered = null;
    };
    const reset = () => {
      clearHover();
      viewport.removeAttribute('data-keyboard-actions');
    };
    const rowAt = (target: EventTarget | null) => {
      const content = target instanceof Element && viewport.contains(target)
        ? target.closest(`.${styles.bubble_row}, .${styles.bubble}, .${styles.file}, .${styles.inline_image}`) : null;
      return content?.closest<HTMLElement>('[data-message-id]') ?? null;
    };
    const usePointer = (event: PointerEvent) => {
      if (!document.hasFocus()) return;
      const row = rowAt(event.target);
      if (row === hovered && !viewport.hasAttribute('data-keyboard-actions')) return;
      reset();
      hovered = row;
      hovered?.setAttribute('data-pointer-actions', '');
    };
    const useKeyboard = (event: KeyboardEvent) => {
      if (document.hasFocus() && !event.metaKey && !event.altKey && !event.ctrlKey) {
        clearHover();
        viewport.setAttribute('data-keyboard-actions', '');
      }
    };
    const controller = new AbortController();
    const options = { signal: controller.signal, capture: true };
    document.addEventListener('pointermove', usePointer, options);
    document.addEventListener('pointerdown', usePointer, options);
    document.addEventListener('keydown', useKeyboard, options);
    document.addEventListener('pointercancel', reset, options);
    viewport.addEventListener('pointerleave', clearHover, { signal: controller.signal });
    viewport.addEventListener('pointerout', (event) => {
      if (hovered && rowAt(event.relatedTarget) !== hovered) clearHover();
    }, options);
    document.addEventListener('visibilitychange', reset, options);
    window.addEventListener('blur', reset, { signal: controller.signal });
    window.addEventListener('focus', reset, { signal: controller.signal });
    return () => controller.abort();
  }, [log]);
}
