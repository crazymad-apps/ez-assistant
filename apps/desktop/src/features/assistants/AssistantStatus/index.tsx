import { observer } from 'mobx-react-lite';
import { useCallback, useEffect, useMemo, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { useRootStore } from '../../../stores/RootStoreContext';
import {
  computeAssistantLiveStatus,
  type AssistantStatusActionKind,
  type AssistantStatusTone,
} from './AssistantStatusStore';
import styles from './index.module.scss';

const WORKING_TEXT_DWELL_MS = 1200;

function formatElapsed(started_at_ms: number, now_ms: number): string {
  const sec = Math.max(0, Math.floor((now_ms - started_at_ms) / 1000));
  if (sec < 60) return `已运行 ${sec} 秒`;
  const min = Math.floor(sec / 60);
  const rem = sec % 60;
  if (min < 60) return rem > 0 ? `已运行 ${min} 分 ${rem} 秒` : `已运行 ${min} 分钟`;
  const hours = Math.floor(min / 60);
  return `已运行 ${hours} 小时 ${min % 60} 分`;
}

/**
 * 抗抖动文案稳定器：
 * - 三态切换（idle / working / error）或切换助理时立即响应；
 * - 同处 working 态下工具文案快速轮换时，保证每段说明至少停留 1.2s，避免顶栏文字闪跳。
 */
function useStabilizedStatusText(
  tone: AssistantStatusTone,
  short_text: string,
  reset_key: string,
): string {
  const [displayed, setDisplayed] = useState(short_text);
  const last_tone_ref = useRef(tone);
  const last_key_ref = useRef(reset_key);
  const last_commit_ref = useRef(0);
  const timer_ref = useRef<number | null>(null);

  useEffect(() => {
    if (timer_ref.current !== null) {
      window.clearTimeout(timer_ref.current);
      timer_ref.current = null;
    }

    const key_changed = last_key_ref.current !== reset_key;
    const tone_changed = last_tone_ref.current !== tone;
    last_key_ref.current = reset_key;
    last_tone_ref.current = tone;

    if (key_changed || tone_changed || tone !== 'working') {
      last_commit_ref.current = Date.now();
      setDisplayed(short_text);
      return;
    }

    if (short_text === displayed) return;

    const elapsed = Date.now() - last_commit_ref.current;
    if (elapsed >= WORKING_TEXT_DWELL_MS) {
      last_commit_ref.current = Date.now();
      setDisplayed(short_text);
      return;
    }

    timer_ref.current = window.setTimeout(() => {
      timer_ref.current = null;
      last_commit_ref.current = Date.now();
      setDisplayed(short_text);
    }, WORKING_TEXT_DWELL_MS - elapsed);

    return () => {
      if (timer_ref.current !== null) {
        window.clearTimeout(timer_ref.current);
        timer_ref.current = null;
      }
    };
  }, [tone, short_text, reset_key, displayed]);

  return displayed;
}

export const AssistantStatusBadge = observer(function AssistantStatusBadge({
  assistant_id,
}: Readonly<{ assistant_id: string }>) {
  const root = useRootStore();
  const store = root.assistants;
  const status_store = store.status;
  const chat = store.chats.get(assistant_id) ?? null;
  const online = root.local_connection.state === 'connected';

  const prev_online_ref = useRef(online);
  useEffect(() => {
    status_store.watch(assistant_id);
  }, [status_store, assistant_id]);

  // 断线重连（false -> true）后刷新一次图谱与渠道状态
  useEffect(() => {
    const was_online = prev_online_ref.current;
    prev_online_ref.current = online;
    if (!was_online && online && status_store.assistant_id === assistant_id) {
      void status_store.refresh();
    }
  }, [online, status_store, assistant_id]);

  const live = computeAssistantLiveStatus({
    online,
    chat,
    graph: status_store.assistant_id === assistant_id ? status_store.graph : null,
    channels: status_store.assistant_id === assistant_id ? status_store.channels : [],
    confirmations: status_store.assistant_id === assistant_id ? status_store.confirmations : [],
    subscriptions: status_store.assistant_id === assistant_id ? status_store.subscriptions : [],
    active_tools: status_store.assistant_id === assistant_id ? status_store.active_tools : new Map(),
    session_started_at: status_store.assistant_id === assistant_id ? status_store.session_started_at : new Map(),
    recent_failures: status_store.assistant_id === assistant_id ? status_store.recent_failures : new Map(),
    contact_typing_ids: status_store.assistant_id === assistant_id ? status_store.contact_typing_ids : new Set(),
  });

  const shown_text = useStabilizedStatusText(live.tone, live.short_text, assistant_id);

  const trigger_ref = useRef<HTMLButtonElement>(null);
  const popover_ref = useRef<HTMLDivElement>(null);
  const close_timer_ref = useRef<number | null>(null);
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<{ top: number; left: number } | null>(null);
  const [now_ms, setNowMs] = useState(() => Date.now());

  const has_timed_items = useMemo(
    () => live.items.some((item) => typeof item.started_at_ms === 'number'),
    [live.items],
  );

  useEffect(() => {
    if (!open || !has_timed_items) return;
    setNowMs(Date.now());
    const id = window.setInterval(() => setNowMs(Date.now()), 1000);
    return () => window.clearInterval(id);
  }, [open, has_timed_items]);

  const clearCloseTimer = useCallback(() => {
    if (close_timer_ref.current !== null) {
      window.clearTimeout(close_timer_ref.current);
      close_timer_ref.current = null;
    }
  }, []);

  const updatePosition = useCallback(() => {
    const trigger = trigger_ref.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    const width = Math.min(300, window.innerWidth - 20);
    const clamped_left = Math.max(10, Math.min(window.innerWidth - width - 10, rect.left));
    setCoords({
      top: Math.min(window.innerHeight - 90, rect.bottom + 6),
      left: clamped_left,
    });
  }, []);

  const openPopover = useCallback(() => {
    clearCloseTimer();
    updatePosition();
    setOpen(true);
  }, [clearCloseTimer, updatePosition]);

  const scheduleClose = useCallback(() => {
    clearCloseTimer();
    close_timer_ref.current = window.setTimeout(() => {
      close_timer_ref.current = null;
      setOpen(false);
    }, 180);
  }, [clearCloseTimer]);

  useEffect(() => () => clearCloseTimer(), [clearCloseTimer]);

  useEffect(() => {
    setOpen(false);
  }, [assistant_id]);

  useEffect(() => {
    if (!open) return;
    updatePosition();
    const onResize = () => updatePosition();
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === 'Escape') {
        event.preventDefault();
        setOpen(false);
      }
    };
    const onPointerDown = (event: PointerEvent) => {
      const target = event.target as Node | null;
      if (!target) return;
      if (trigger_ref.current?.contains(target) || popover_ref.current?.contains(target)) return;
      setOpen(false);
    };
    window.addEventListener('resize', onResize);
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('pointerdown', onPointerDown, true);
    return () => {
      window.removeEventListener('resize', onResize);
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('pointerdown', onPointerDown, true);
    };
  }, [open, updatePosition]);

  const runAction = useCallback(
    (kind: AssistantStatusActionKind) => {
      setOpen(false);
      if (kind === 'reconnect') {
        root.retryLocalConnection();
      } else if (kind === 'change_model') {
        store.requestModelPicker(assistant_id);
      } else if (kind === 'open_panel') {
        store.setPanelOpen(true);
      } else if (kind === 'refresh_chat') {
        void store.refresh(assistant_id);
      } else if (kind === 'dismiss_error') {
        status_store.dismissFailures();
      }
    },
    [assistant_id, root, status_store, store],
  );

  const aria_label = `助理状态：${live.headline}，${shown_text}`;

  return (
    <>
      <button
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label={aria_label}
        className={styles.trigger}
        data-assistant-status-tone={live.tone}
        data-open={open ? 'true' : 'false'}
        data-tauri-drag-region="false"
        onClick={() => {
          if (open) setOpen(false);
          else openPopover();
        }}
        onMouseDown={(event) => event.stopPropagation()}
        onMouseEnter={openPopover}
        onMouseLeave={scheduleClose}
        ref={trigger_ref}
        type="button"
      >
        <span aria-hidden="true" className={styles.dot} data-tone={live.tone} />
        <span className={styles.text} data-tone={live.tone}>
          {shown_text}
        </span>
      </button>

      {open &&
        coords &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            aria-label="助理实时状态"
            className={styles.popover}
            data-assistant-status-popover="true"
            onMouseEnter={clearCloseTimer}
            onMouseLeave={scheduleClose}
            ref={popover_ref}
            role="dialog"
            style={{ top: `${coords.top}px`, left: `${coords.left}px` }}
          >
            <div className={styles.popover_head}>
              <span aria-hidden="true" className={styles.dot} data-tone={live.tone} />
              <strong>{live.headline}</strong>
            </div>

            {live.items.length === 0 ? (
              <p className={styles.popover_summary}>{live.summary}</p>
            ) : (
              <ul className={styles.detail_list}>
                {live.items.map((entry) => (
                  <li className={styles.detail_row} key={entry.id}>
                    <div className={styles.detail_top}>
                      <span className={styles.detail_title}>{entry.title}</span>
                      {typeof entry.started_at_ms === 'number' && (
                        <span className={styles.detail_time}>
                          {formatElapsed(entry.started_at_ms, now_ms)}
                        </span>
                      )}
                    </div>
                    {entry.description && (
                      <p className={styles.detail_desc}>{entry.description}</p>
                    )}
                    {entry.action && (
                      <div className={styles.detail_actions}>
                        <button
                          className={styles.action_button}
                          onClick={() => runAction(entry.action!.kind)}
                          type="button"
                        >
                          {entry.action.label}
                        </button>
                      </div>
                    )}
                  </li>
                ))}
              </ul>
            )}
          </div>,
          document.body,
        )}
    </>
  );
});
