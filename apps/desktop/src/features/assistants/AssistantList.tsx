import { observer } from 'mobx-react-lite';
import { useCallback, useEffect, useState } from 'react';
import type { AssistantSnapshot, ModelSelection, ReasoningEffortKey } from '@ez-assistant/protocol';
import { Icon } from '../../components/Icon';
import { ContextMenu, type ContextMenuLocation } from '../../components/ContextMenu';
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from '../../components/DropdownMenu';
import { useRootStore } from '../../stores/RootStoreContext';
import { ModelPicker } from '../settings/ModelPicker';
import { effortCategories, useModelEfforts } from '../settings/ModelPicker/reasoningEffort';
import { assistantPath } from './AssistantStore';
import styles from './assistant.module.scss';

const MODES = [
  ['collaboration', '协作模式', 'messages', '自己组织项目与会话'],
  ['assistant', '助理模式', 'bot', '把工作交给助理'],
] as const;

/** Moki 品牌两行头部模式下拉：与左侧 Moki 动态字标联动切换协作/助理模式。 */
export const ModePicker = observer(function ModePicker({
  on_change,
}: {
  on_change(): void;
}) {
  const { assistants } = useRootStore();
  const current = MODES.find(([id]) => id === assistants.mode) ?? MODES[0];
  const select = (id: (typeof MODES)[number][0]) => {
    if (assistants.mode === id) return;
    assistants.setMode(id);
    on_change();
  };
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        aria-label={`工作模式：${current[1]}`}
        className={styles.mode_dropdown_trigger}
        data-mode-trigger={current[0]}
      >
        <span>{current[1]}</span>
        <Icon name="chevron-down" size={14} />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" aria-label="工作模式" className={styles.mode_dropdown_menu}>
        {MODES.map(([id, label, icon, description]) => {
          const checked = assistants.mode === id;
          return (
            <DropdownMenuItem
              key={id}
              aria-current={checked ? "true" : undefined}
              className={styles.mode_dropdown_item}
              data-mode={id}
              data-selected={checked ? "true" : "false"}
              onSelect={() => select(id)}
            >
              <Icon name={icon} size={15} />
              <span className={styles.mode_dropdown_copy}>
                <strong>{label}</strong>
                <small>{description}</small>
              </span>
              {checked && <Icon name="check" size={14} />}
            </DropdownMenuItem>
          );
        })}
      </DropdownMenuContent>
    </DropdownMenu>
  );
});

export const Avatar = observer(function Avatar({
  item,
}: {
  item: Pick<AssistantSnapshot, 'assistant_id' | 'avatar_hash' | 'name'>;
}) {
  const { assistants } = useRootStore();
  const client = assistants.client;
  const hash = item.avatar_hash;
  const [image, setImage] = useState<{ hash: string; url: string } | null>(null);
  useEffect(() => {
    if (!client || !hash) return;
    const abort = new AbortController();
    let url: string | undefined;
    void client
      .resource(assistantPath(item.assistant_id) + '/avatar', { signal: abort.signal }, (r) => r.blob())
      .then((blob) => {
        if (abort.signal.aborted) return;
        url = URL.createObjectURL(blob);
        setImage({ hash, url });
      })
      .catch(() => {});
    return () => {
      abort.abort();
      if (url) URL.revokeObjectURL(url);
    };
  }, [client, item.assistant_id, hash]);
  return (
    <span className={styles.avatar} aria-hidden="true">
      {image && hash === image.hash ? (
        <img src={image.url} alt="" onError={() => setImage(null)} />
      ) : (
        Array.from(item.name.trim())[0] || <Icon name="bot" size={18} />
      )}
    </span>
  );
});

export const AssistantList = observer(function AssistantList({ on_select }: { on_select(): void }) {
  const { assistants } = useRootStore();
  const [menu, setMenu] = useState<{ id: string; location: ContextMenuLocation } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  return (
    <nav aria-label="助理列表" className={styles.list}>
      <h2>助理</h2>
      {assistants.loading ? (
        <div role="status" aria-label="正在读取助理">
          {[1, 2, 3].map((n) => (
            <div key={n} className={styles.skeleton} />
          ))}
        </div>
      ) : assistants.error ? (
        <p role="alert">
          {assistants.error} <button onClick={assistants.list}>重试</button>
        </p>
      ) : (
        !assistants.items.length && <p>还没有助理</p>
      )}
      {assistants.items.map((item) => (
        <button
          key={item.assistant_id}
          className={styles.row_main}
          aria-current={!assistants.selected_group && assistants.selected === item.assistant_id ? 'page' : undefined}
          aria-haspopup="menu"
          aria-keyshortcuts="Shift+F10"
          onContextMenu={(event) => {
            event.preventDefault();
            if (!assistants.client) return;
            event.currentTarget.focus({ preventScroll: true });
            setMenu({ id: item.assistant_id, location: { x: event.clientX, y: event.clientY } });
          }}
          onKeyDown={(event) => {
            if (event.key !== 'ContextMenu' && !(event.shiftKey && event.key === 'F10')) return;
            event.preventDefault();
            if (!assistants.client) return;
            const { left, bottom } = event.currentTarget.getBoundingClientRect();
            setMenu({ id: item.assistant_id, location: { x: left, y: bottom } });
          }}
          onClick={() => {
            assistants.select(item.assistant_id);
            on_select();
          }}
        >
          <Avatar item={item} />
          <span className={styles.row_text}>
            <strong title={item.name}>{item.name}</strong>
            <small>
              {item.last_message
                ? (item.last_message.sender === 'owner' ? '我：' : '') + item.last_message.preview
                : '暂无消息'}
            </small>
          </span>
          <span className={styles.row_side}>
            <time>{shortTime(item.last_message?.created_at_ms ?? item.created_at_ms)}</time>
            {item.notifications_muted && (
              <span className={styles.muted_icon} title="已开启消息免打扰" aria-label="已开启消息免打扰" role="img">
                <Icon name="bell-off" size={12} />
              </span>
            )}
          </span>
        </button>
      ))}
      {menu && assistants.items.some((item) => item.assistant_id === menu.id) && (
        <ContextMenu
          aria_label="助理操作"
          location={menu.location}
          on_close={closeMenu}
          items={[
            { label: '助理设置', disabled: !assistants.client, on_select: () => assistants.openDialog({ kind: 'edit', id: menu.id }) },
            { label: '删除助理', disabled: !assistants.client, on_select: () => assistants.openDialog({ kind: 'delete', id: menu.id }) },
          ]}
        />
      )}
    </nav>
  );
});
export function shortTime(ms: number) {
  const date = new Date(ms);
  return date.toDateString() === new Date().toDateString()
    ? date.toLocaleTimeString('zh-CN', { hour: '2-digit', minute: '2-digit' })
    : date.toLocaleDateString('zh-CN', { month: 'numeric', day: 'numeric' });
}
export const AssistantModel = observer(function AssistantModel(props: {
  value: ModelSelection | null;
  effort: ReasoningEffortKey | null;
  open: boolean;
  setOpen(open: boolean): void;
  /** 换模型时强度一并恢复默认，避免沿用上一个模型的档位。 */
  select(value: ModelSelection | null, effort: ReasoningEffortKey | null): Promise<boolean>;
  disabled?: boolean;
  trigger_variant?: 'field';
  trigger_class_name?: string;
  title?: string;
  /** 未单独选择时的说明；缺省为跟随默认模型。 */
  unset_label?: string;
  /** 跟随默认模型时的自定义触发按钮文案（不影响有效模型及推理强度解析）。 */
  default_display_label?: string;
}) {
  const root = useRootStore();
  const app = root.local_projection.application;
  const client = root.assistants.client;
  const follow_default_label =
    props.unset_label ??
    '跟随默认模型（当前：' + (app?.model_settings.default_model?.model_id ?? '未设置') + '）';
  // 有 unset_label 时空值跟随另一处设置，强度也在那里选择；否则空值就是默认模型。
  const effective = props.value ?? (props.unset_label ? null : (app?.model_settings.default_model ?? null));
  const efforts = useModelEfforts(effective, props.open, {
    client,
    connected: root.local_connection.state === 'connected',
  });
  async function select(value: ModelSelection | null, effort: ReasoningEffortKey | null) {
    const ok = await props.select(value, effort);
    if (ok) props.setOpen(false);
    return ok;
  }
  const model_label = props.value?.model_id ?? props.unset_label ?? props.default_display_label ?? '跟随默认模型';
  return (
    <ModelPicker
      trigger_class_name={props.trigger_class_name ?? (props.trigger_variant ? undefined : styles.model)}
      trigger_variant={props.trigger_variant}
      title={props.title ?? '聊天模型'}
      label={props.effort && effective ? model_label + ' · ' + props.effort : model_label}
      additional_categories={effortCategories(props.effort, efforts, (effort) => select(props.value, effort))}
      selection={props.value}
      providers={app?.providers ?? []}
      runtime_target={client ? { client, model_settings: app?.model_settings } : undefined}
      disabled={!client || props.disabled}
      follow_default
      follow_default_label={follow_default_label}
      show_manage_providers={false}
      open={props.open}
      onOpenChange={props.setOpen}
      onSelect={(value) => select(value, null)}
    />
  );
});
