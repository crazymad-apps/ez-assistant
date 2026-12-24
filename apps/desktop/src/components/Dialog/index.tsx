import {
  useEffect,
  useRef,
  type PropsWithChildren,
  type RefObject,
  type TransitionEventHandler,
} from "react";
import { createPortal } from "react-dom";
import { gsap, MOTION_DURATION, MOTION_EASE, runMotion, useGSAP } from "../Motion";
import { usePresence, usePresenceBoundary, type PresenceState } from "../Presence";

type DialogProps = PropsWithChildren<Readonly<{
  aria_describedby?: string;
  aria_label?: string;
  aria_labelledby?: string;
  backdrop_class_name: string;
  dialog_class_name: string;
  dismissible?: boolean;
  initial_focus_ref?: RefObject<HTMLElement | null>;
  motion?: "css" | "gsap";
  on_close: () => void;
  open?: boolean;
  on_exit_transition_end?: TransitionEventHandler<HTMLDivElement>;
  presence_state?: PresenceState;
}>>;

const modal_stack: symbol[] = [];
const focusable_selector = [
  "a[href]",
  "button:not(:disabled)",
  "input:not(:disabled)",
  "select:not(:disabled)",
  "textarea:not(:disabled)",
  "[tabindex]:not([tabindex='-1'])",
].join(",");

export function Dialog(props: DialogProps) {
  const open = props.open ?? true;
  const gsap_motion = props.motion === "gsap";
  const local_presence = usePresence(open, gsap_motion ? 180 : 120);
  const boundary_presence = usePresenceBoundary();
  const mounted = props.presence_state || boundary_presence ? true : local_presence.mounted;
  const presence_state = props.presence_state ?? boundary_presence?.state ?? local_presence.state;
  const retained_children_ref = useRef(props.children);
  if (open) retained_children_ref.current = props.children;
  const backdrop_ref = useRef<HTMLDivElement>(null);
  const dialog_ref = useRef<HTMLElement>(null);
  const entered_once_ref = useRef(false);
  const opener_ref = useRef<HTMLElement | null>(null);
  const instance_ref = useRef(Symbol("dialog"));
  const on_close_ref = useRef(props.on_close);
  const dismissible_ref = useRef(props.dismissible ?? true);
  const interactive_ref = useRef(presence_state !== "exiting");
  on_close_ref.current = props.on_close;
  interactive_ref.current = presence_state !== "exiting";
  dismissible_ref.current = (props.dismissible ?? true) && interactive_ref.current;

  useEffect(() => {
    const instance = instance_ref.current;
    const dialog = dialog_ref.current;
    if (!dialog) {
      return undefined;
    }
    const dialog_element: HTMLElement = dialog;

    opener_ref.current = document.activeElement instanceof HTMLElement ? document.activeElement : null;
    modal_stack.push(instance);
    const focus_frame = requestAnimationFrame(() => {
      const initial_focus = props.initial_focus_ref?.current ?? getFocusableElements(dialog_element)[0] ?? dialog_element;
      initial_focus.focus();
    });

    function handleKeyDown(event: KeyboardEvent) {
      if (modal_stack.at(-1) !== instance) {
        return;
      }
      if (!interactive_ref.current) {
        if (event.key === "Tab") event.preventDefault();
        return;
      }
      if (event.key === "Escape" && dismissible_ref.current) {
        event.preventDefault();
        event.stopPropagation();
        on_close_ref.current();
        return;
      }
      if (event.key !== "Tab") {
        return;
      }

      const elements = getFocusableElements(dialog_element);
      if (elements.length === 0) {
        event.preventDefault();
        dialog_element.focus();
        return;
      }
      const first = elements[0];
      const last = elements[elements.length - 1];
      const active = document.activeElement;
      if (event.shiftKey && (active === first || !dialog_element.contains(active))) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (active === last || !dialog_element.contains(active))) {
        event.preventDefault();
        first.focus();
      }
    }

    document.addEventListener("keydown", handleKeyDown, true);
    return () => {
      cancelAnimationFrame(focus_frame);
      document.removeEventListener("keydown", handleKeyDown, true);
      const stack_index = modal_stack.lastIndexOf(instance);
      if (stack_index >= 0) {
        modal_stack.splice(stack_index, 1);
      }
      if (opener_ref.current?.isConnected) {
        opener_ref.current.focus();
      }
      opener_ref.current = null;
    };
  }, [mounted, props.initial_focus_ref]);

  useGSAP(
    () => {
      if (!gsap_motion || !mounted) {
        entered_once_ref.current = false;
        return;
      }
      const backdrop = backdrop_ref.current;
      const dialog = dialog_ref.current;
      if (!backdrop || !dialog) return;

      if (presence_state === "exiting") {
        entered_once_ref.current = false;
        return runMotion((reduced) => {
          if (reduced) {
            gsap.set([backdrop, dialog], { opacity: 0 });
            return;
          }
          gsap.to(backdrop, {
            opacity: 0,
            duration: MOTION_DURATION.dialog_exit,
            ease: MOTION_EASE.exit,
            overwrite: "auto",
          });
          gsap.to(dialog, {
            opacity: 0,
            y: 8,
            scale: 0.96,
            duration: MOTION_DURATION.dialog_exit,
            ease: MOTION_EASE.exit,
            overwrite: "auto",
          });
        }, backdrop_ref);
      }

      if (entered_once_ref.current) return;
      entered_once_ref.current = true;
      return runMotion((reduced) => {
        if (reduced) {
          gsap.set([backdrop, dialog], { opacity: 1, clearProps: "transform" });
          return;
        }
        gsap.fromTo(
          backdrop,
          { opacity: 0 },
          {
            opacity: 1,
            duration: MOTION_DURATION.fast,
            ease: MOTION_EASE.enter,
            overwrite: "auto",
          },
        );
        gsap.fromTo(
          dialog,
          { opacity: 0, y: 12, scale: 0.945 },
          {
            opacity: 1,
            y: 0,
            scale: 1,
            duration: MOTION_DURATION.dialog_enter,
            ease: MOTION_EASE.spring,
            clearProps: "transform",
            overwrite: "auto",
          },
        );
      }, backdrop_ref);
    },
    { dependencies: [gsap_motion, mounted, presence_state], scope: backdrop_ref },
  );

  if (!mounted) return null;

  const overlay_root = document.querySelector<HTMLElement>("#overlay-root") ?? document.body;
  return createPortal(
    <div
      className={props.backdrop_class_name}
      data-ez-dialog-backdrop
      data-gsap-dialog={gsap_motion ? "true" : undefined}
      data-overlay-region="modal"
      data-presence={presence_state}
      onMouseDown={(event) => {
        if (event.target === event.currentTarget && dismissible_ref.current) {
          on_close_ref.current();
        }
      }}
      onTransitionEnd={(event) => {
        local_presence.onTransitionEnd(event);
        boundary_presence?.onTransitionEnd(event);
        props.on_exit_transition_end?.(event);
      }}
      ref={backdrop_ref}
    >
      <section
        aria-describedby={props.aria_describedby}
        aria-label={props.aria_label}
        aria-labelledby={props.aria_labelledby}
        aria-hidden={presence_state === "exiting" ? true : undefined}
        aria-modal={presence_state === "exiting" ? undefined : "true"}
        className={props.dialog_class_name}
        data-ez-dialog-content
        data-gsap-dialog={gsap_motion ? "true" : undefined}
        data-presence={presence_state}
        inert={presence_state === "exiting" ? true : undefined}
        ref={dialog_ref}
        role="dialog"
        tabIndex={-1}
      >
        {open ? props.children : retained_children_ref.current}
      </section>
    </div>,
    overlay_root,
  );
}

function getFocusableElements(container: HTMLElement): HTMLElement[] {
  return Array.from(container.querySelectorAll<HTMLElement>(focusable_selector))
    .filter((element) => element.getAttribute("aria-hidden") !== "true" && !element.hidden);
}
