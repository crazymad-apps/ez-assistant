import { useCallback, useEffect, useRef, useState, type PointerEvent as ReactPointerEvent, type RefObject } from "react";
import type { WorkspacePaneOrder } from "../../stores/NavigationStore";

export type DraggablePane = "chat" | "workbench";
export type PaneDropSide = "left" | "right";

export type PaneSwapDragState = Readonly<{
  source: DraggablePane;
  pointer_x: number;
  pointer_y: number;
  target_side: PaneDropSide;
  will_swap: boolean;
}>;

const DRAG_ACTIVATION_THRESHOLD_PX = 6;

interface PendingDrag {
  readonly source: DraggablePane;
  readonly pointer_id: number;
  readonly start_x: number;
  readonly start_y: number;
  readonly target_element: HTMLElement | null;
  active: boolean;
  latest_state: PaneSwapDragState | null;
}

function sourceSideFor(source: DraggablePane, order: WorkspacePaneOrder): PaneDropSide {
  if (order === "chat-first") return source === "chat" ? "left" : "right";
  return source === "workbench" ? "left" : "right";
}

function orderForPlacement(source: DraggablePane, side: PaneDropSide): WorkspacePaneOrder {
  if (source === "chat") return side === "left" ? "chat-first" : "workbench-first";
  return side === "left" ? "workbench-first" : "chat-first";
}

/**
 * 基于 Pointer Events 的分栏拖动互换状态机。
 * 避开 HTML5 DnD，在拖动激活期间通过 html[data-pane-dragging] 屏蔽插件 iframe 指针劫持。
 */
export function usePaneSwapDrag(options: Readonly<{
  enabled: boolean;
  pane_order: WorkspacePaneOrder;
  app_body_ref: RefObject<HTMLDivElement | null>;
  left_offset_px: number;
  on_commit_order: (order: WorkspacePaneOrder) => void;
}>): Readonly<{
  drag_state: PaneSwapDragState | null;
  startPaneDrag: (source: DraggablePane, event: ReactPointerEvent<HTMLElement>) => void;
}> {
  const [drag_state, setDragState] = useState<PaneSwapDragState | null>(null);
  const pending_ref = useRef<PendingDrag | null>(null);
  const options_ref = useRef(options);
  options_ref.current = options;

  const computeDragState = useCallback((source: DraggablePane, client_x: number, client_y: number): PaneSwapDragState => {
    const { app_body_ref, left_offset_px, pane_order } = options_ref.current;
    const rect = app_body_ref.current?.getBoundingClientRect();
    const left_edge = (rect?.left ?? 0) + left_offset_px;
    const right_edge = rect && rect.width > 0 ? rect.right : window.innerWidth;
    const midpoint = left_edge + Math.max(0, right_edge - left_edge) / 2;
    const target_side: PaneDropSide = client_x < midpoint ? "left" : "right";
    const will_swap = target_side !== sourceSideFor(source, pane_order);
    return {
      source,
      pointer_x: client_x,
      pointer_y: client_y,
      target_side,
      will_swap,
    };
  }, []);

  const cleanup = useCallback((commit: boolean) => {
    const pending = pending_ref.current;
    if (!pending) return;
    pending_ref.current = null;
    delete document.documentElement.dataset.paneDragging;
    try {
      if (pending.target_element?.hasPointerCapture?.(pending.pointer_id)) {
        pending.target_element.releasePointerCapture(pending.pointer_id);
      }
    } catch {
      // 某些虚拟环境不支持 pointer capture，静默忽略。
    }
    setDragState(null);
    if (commit && pending.active && pending.latest_state?.will_swap) {
      options_ref.current.on_commit_order(
        orderForPlacement(pending.source, pending.latest_state.target_side),
      );
    }
  }, []);

  useEffect(() => {
    if (!options.enabled && pending_ref.current) {
      cleanup(false);
    }
  }, [options.enabled, cleanup]);

  useEffect(() => {
    function handlePointerMove(event: PointerEvent) {
      const pending = pending_ref.current;
      if (!pending || event.pointerId !== pending.pointer_id) return;
      if (!pending.active) {
        const distance = Math.hypot(event.clientX - pending.start_x, event.clientY - pending.start_y);
        if (distance < DRAG_ACTIVATION_THRESHOLD_PX) return;
        pending.active = true;
        document.documentElement.dataset.paneDragging = pending.source;
      }
      const next = computeDragState(pending.source, event.clientX, event.clientY);
      pending.latest_state = next;
      setDragState(next);
    }

    function handlePointerUp(event: PointerEvent) {
      const pending = pending_ref.current;
      if (!pending || event.pointerId !== pending.pointer_id) return;
      if (pending.active) {
        pending.latest_state = computeDragState(pending.source, event.clientX, event.clientY);
      }
      cleanup(true);
    }

    function handlePointerCancel(event: PointerEvent) {
      const pending = pending_ref.current;
      if (!pending || event.pointerId !== pending.pointer_id) return;
      cleanup(false);
    }

    function handleKeyDown(event: KeyboardEvent) {
      if (event.key !== "Escape" || !pending_ref.current) return;
      event.preventDefault();
      cleanup(false);
    }

    function handleBlur() {
      if (pending_ref.current) cleanup(false);
    }

    window.addEventListener("pointermove", handlePointerMove);
    window.addEventListener("pointerup", handlePointerUp);
    window.addEventListener("pointercancel", handlePointerCancel);
    window.addEventListener("keydown", handleKeyDown);
    window.addEventListener("blur", handleBlur);
    return () => {
      window.removeEventListener("pointermove", handlePointerMove);
      window.removeEventListener("pointerup", handlePointerUp);
      window.removeEventListener("pointercancel", handlePointerCancel);
      window.removeEventListener("keydown", handleKeyDown);
      window.removeEventListener("blur", handleBlur);
      cleanup(false);
    };
  }, [cleanup, computeDragState]);

  const startPaneDrag = useCallback((source: DraggablePane, event: ReactPointerEvent<HTMLElement>) => {
    if (!options_ref.current.enabled || event.button !== 0) return;
    event.preventDefault();
    event.stopPropagation();
    if (pending_ref.current) cleanup(false);
    try {
      event.currentTarget.setPointerCapture?.(event.pointerId);
    } catch {
      // jsdom 不实现 setPointerCapture，回退依赖 window pointer 事件。
    }
    pending_ref.current = {
      source,
      pointer_id: event.pointerId,
      start_x: event.clientX,
      start_y: event.clientY,
      target_element: event.currentTarget,
      active: false,
      latest_state: null,
    };
  }, [cleanup]);

  return { drag_state, startPaneDrag };
}
