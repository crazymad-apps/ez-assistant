import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import styles from "./index.module.scss";

export type ContextMenuLocation = Readonly<{ x: number; y: number }>;

export type ContextMenuItem = Readonly<{
  disabled?: boolean;
  label: string;
  on_select: () => void;
}>;

export function ContextMenu(props: Readonly<{
  aria_label?: string;
  items: readonly ContextMenuItem[];
  location: ContextMenuLocation;
  on_close: () => void;
}>) {
  const menu_ref = useRef<HTMLDivElement>(null);
  const opener_ref = useRef<HTMLElement | null>(
    document.activeElement instanceof HTMLElement ? document.activeElement : null,
  );
  const { on_close } = props;
  const close_ref = useRef(on_close);
  close_ref.current = on_close;
  const [position, setPosition] = useState({ left: 0, top: 0, ready: false });

  useLayoutEffect(() => {
    const menu = menu_ref.current;
    if (!menu) return;
    const update = () => {
      const bounds = menu.getBoundingClientRect();
      setPosition({
        left: Math.max(8, Math.min(props.location.x, window.innerWidth - bounds.width - 8)),
        top: Math.max(8, Math.min(props.location.y, window.innerHeight - bounds.height - 8)),
        ready: true,
      });
    };
    update();
    const observer = new ResizeObserver(update);
    observer.observe(menu);
    window.addEventListener("resize", update);
    return () => {
      observer.disconnect();
      window.removeEventListener("resize", update);
    };
  }, [props.location.x, props.location.y]);

  useLayoutEffect(() => {
    if (position.ready) menu_ref.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus({ preventScroll: true });
  }, [position.ready]);

  useEffect(() => {
    const close = (event: PointerEvent) => {
      if (event.target instanceof Node && !menu_ref.current?.contains(event.target)) close_ref.current();
    };
    // 菜单绑定到视口坐标，触发项滚动后关闭。
    const closeOnScroll = (event: Event) => {
      if (!(event.target instanceof Node) || !menu_ref.current?.contains(event.target)) close_ref.current();
    };
    document.addEventListener("pointerdown", close, true);
    document.addEventListener("scroll", closeOnScroll, true);
    return () => {
      document.removeEventListener("pointerdown", close, true);
      document.removeEventListener("scroll", closeOnScroll, true);
      if (opener_ref.current?.isConnected) opener_ref.current.focus({ preventScroll: true });
    };
  }, []);

  // 消息的 content-visibility 会建立 fixed 定位包含块；Portal 保证 clientX/Y 始终对应视口。
  return createPortal(
    <div
      className={styles.menu}
      data-overlay-region="floating"
      data-position-ready={position.ready}
      onKeyDown={(event) => {
        if (event.key === "Escape") {
          event.preventDefault();
          on_close();
        } else if (event.key === "ArrowDown" || event.key === "ArrowUp") {
          event.preventDefault();
          const items = Array.from(event.currentTarget.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
          const index = items.findIndex((item) => item === document.activeElement);
          const step = event.key === "ArrowDown" ? 1 : -1;
          if (items.length) items[(index + step + items.length) % items.length].focus();
        }
      }}
      ref={menu_ref}
      role="menu"
      aria-label={props.aria_label}
      style={{
        left: position.left,
        top: position.top,
      }}
    >
      {props.items.map((item) => (
        <button
          disabled={item.disabled}
          key={item.label}
          onClick={() => {
            item.on_select();
            on_close();
          }}
          role="menuitem"
          type="button"
        >
          {item.label}
        </button>
      ))}
    </div>,
    document.querySelector("#overlay-root") ?? document.body,
  );
}
