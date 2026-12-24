import { observer } from 'mobx-react-lite';
import { useCallback, useEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Icon } from '../../../components/Icon';
import { useRootStore } from '../../../stores/RootStoreContext';
import type { ActivityNotificationCategory, ActivityNotificationItem } from '../ActivityInboxStore';
import styles from './index.module.scss';

const CATEGORY_LABEL: Readonly<Record<ActivityNotificationCategory, string>> = {
  turn_completed: '任务完成',
  turn_failed: '执行异常',
  approval: '需要审批',
  feedback: '等待回答',
  assistant_message: '新消息',
  assistant_group_message: '群聊消息',
  assistant_confirmation: '待确认',
  assistant_task_completed: '任务完成',
  agent_notice: '主动提醒',
};

function formatRelativeTime(timestamp: number): string {
  const delta_ms = Math.max(0, Date.now() - timestamp);
  if (delta_ms < 45_000) return '刚刚';
  const minutes = Math.floor(delta_ms / 60_000);
  if (minutes < 60) return `${minutes} 分钟前`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `${hours} 小时前`;
  const date = new Date(timestamp);
  return `${String(date.getMonth() + 1).padStart(2, '0')}/${String(date.getDate()).padStart(2, '0')}`;
}

export const ActivityNotificationBell = observer(function ActivityNotificationBell({
  className,
}: Readonly<{ className?: string }>) {
  const store = useRootStore();
  const inbox = store.activity_inbox;
  const has_unread = inbox.has_unread;
  const items = inbox.sorted_items;

  const button_ref = useRef<HTMLButtonElement>(null);
  const popover_ref = useRef<HTMLDivElement>(null);
  const close_timer_ref = useRef<number | null>(null);
  const [open, setOpen] = useState(false);
  const [coords, setCoords] = useState<{ top: number; left: number } | null>(null);

  const clearCloseTimer = useCallback(() => {
    if (close_timer_ref.current !== null) {
      window.clearTimeout(close_timer_ref.current);
      close_timer_ref.current = null;
    }
  }, []);

  const updatePosition = useCallback(() => {
    const trigger = button_ref.current;
    if (!trigger) return;
    const rect = trigger.getBoundingClientRect();
    const panel_width = Math.min(312, window.innerWidth - 20);
    const preferred_left = rect.right - panel_width;
    const clamped_left = Math.max(
      10,
      Math.min(window.innerWidth - panel_width - 10, preferred_left < 10 ? rect.left : preferred_left),
    );
    setCoords({
      top: Math.min(window.innerHeight - 80, rect.bottom + 6),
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
      if (button_ref.current?.contains(target) || popover_ref.current?.contains(target)) return;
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

  const handleOpenItem = useCallback(
    (item: ActivityNotificationItem) => {
      setOpen(false);
      void store.openActivityNotification(item.id);
    },
    [store],
  );

  const label = has_unread ? '通知中心（有未读通知）' : '通知中心';

  return (
    <>
      <button
        aria-expanded={open}
        aria-haspopup="dialog"
        aria-label={label}
        className={className ? `${styles.trigger} ${className}` : styles.trigger}
        data-active={has_unread ? 'true' : 'false'}
        data-open={open ? 'true' : 'false'}
        data-tauri-drag-region="false"
        onClick={() => {
          if (open) setOpen(false);
          else openPopover();
        }}
        onMouseDown={(event) => event.stopPropagation()}
        onMouseEnter={openPopover}
        onMouseLeave={scheduleClose}
        ref={button_ref}
        title={label}
        type="button"
      >
        <Icon name="bell" size={16} />
      </button>

      {open &&
        coords &&
        typeof document !== 'undefined' &&
        createPortal(
          <div
            aria-label="通知中心列表"
            className={styles.popover}
            data-activity-notification-popover="true"
            onMouseEnter={clearCloseTimer}
            onMouseLeave={scheduleClose}
            ref={popover_ref}
            role="dialog"
            style={{ top: `${coords.top}px`, left: `${coords.left}px` }}
          >
            <header className={styles.header}>
              <strong className={styles.header_title}>通知</strong>
              <div className={styles.header_actions}>
                {has_unread && (
                  <button
                    className={styles.text_action}
                    onClick={() => inbox.markAllRead()}
                    type="button"
                  >
                    全部已读
                  </button>
                )}
                {items.length > 0 && (
                  <button
                    className={styles.text_action}
                    onClick={() => inbox.clearAll()}
                    type="button"
                  >
                    清空
                  </button>
                )}
              </div>
            </header>

            {items.length === 0 ? (
              <div className={styles.empty}>
                <Icon name="bell" size={16} />
                <span>暂无新通知</span>
              </div>
            ) : (
              <ul className={styles.list}>
                {items.map((item) => (
                  <li className={styles.row} data-unread={!item.read ? 'true' : 'false'} key={item.id}>
                    <button
                      className={styles.row_button}
                      onClick={() => handleOpenItem(item)}
                      type="button"
                    >
                      <div className={styles.row_meta}>
                        {!item.read && <span aria-hidden="true" className={styles.unread_dot} />}
                        <span className={styles.mode_text} data-mode={item.mode}>
                          {item.mode === 'assistant' ? '助理模式' : '协作模式'}
                        </span>
                        <span aria-hidden="true" className={styles.meta_sep}>·</span>
                        <span className={styles.category_text}>{CATEGORY_LABEL[item.category]}</span>
                        <time className={styles.time}>{formatRelativeTime(item.created_at_ms)}</time>
                      </div>
                      <div className={styles.row_title}>{item.title}</div>
                      <div className={styles.row_summary}>{item.summary}</div>
                    </button>
                    <button
                      aria-label={`移除通知：${item.title}`}
                      className={styles.dismiss_button}
                      onClick={(event) => {
                        event.stopPropagation();
                        inbox.dismiss(item.id);
                      }}
                      title="移除此通知"
                      type="button"
                    >
                      <Icon name="x" size={12} />
                    </button>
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
