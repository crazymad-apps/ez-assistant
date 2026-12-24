import { useEffect, useId, useRef, useState, type ReactNode } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantContactSnapshot, AssistantListItem } from '@ez-assistant/protocol';
import { Checkbox } from '../../../components/Checkbox';
import { Icon } from '../../../components/Icon';
import { useRootStore } from '../../../stores/RootStoreContext';
import { AssistantModel, Avatar } from '../AssistantList';
import { failureMessage } from '../AssistantStore';
import { FilesOverview, FilesView } from './FilesView';
import { SchedulesSection } from './SchedulesSection';
import { ChannelsSection } from './ChannelsSection';
import { ContactChatView, ContactsSection } from './ContactsSection';
import { MemoryRequestsSection } from './MemoryRequestsSection';
import { SearchView } from './SearchView';
import { SubscriptionsSection } from './SubscriptionsSection';
import styles from './index.module.scss';

type View = 'main' | 'files' | 'search' | 'contact';
type FilesTab = 'files' | 'images';
export type PanelMode = 'inline' | 'overlay' | 'hidden';

const FOCUSABLE = [
  'a[href]',
  'button:not(:disabled)',
  'input:not(:disabled)',
  'select:not(:disabled)',
  'textarea:not(:disabled)',
  "[tabindex]:not([tabindex='-1'])",
].join(',');

/**
 * 助理右侧栏。与协作模式资源栏共用右侧栏位：宽度足够时并排（inline），
 * 否则以覆盖层显示（overlay）。只读取私聊与计划数据，不展示助理内部会话。
 */
export const AssistantInfoPanel = observer(function AssistantInfoPanel({
  item,
  mode,
}: {
  item: AssistantListItem;
  mode: PanelMode;
}) {
  const { assistants: store } = useRootStore();
  const [view, setView] = useState<View>('main');
  const [contact, setContact] = useState<AssistantContactSnapshot | null>(null);
  // 从搜索页进入文件列表时，返回回到搜索页。
  const [files_entry, setFilesEntry] = useState<{ tab: FilesTab; from: View }>({ tab: 'files', from: 'main' });
  const close = () => store.setPanelOpen(false);
  const model_picker_request = store.model_picker_request;
  useEffect(() => {
    if (model_picker_request && model_picker_request.assistant_id === item.assistant_id && view !== 'main') {
      setView('main');
    }
  }, [model_picker_request, item.assistant_id, view]);
  const locate = (message_id: string) => {
    store.requestJump(item.assistant_id, message_id);
    if (mode === 'overlay') close();
  };
  const content =
    view === 'contact' && contact ? (
      <ContactChatView item={item} contact={contact} back={() => setView('main')} />
    ) : view === 'files' ? (
      <FilesView key={files_entry.tab + files_entry.from} item={item} initial_tab={files_entry.tab} back={() => setView(files_entry.from)} locate={locate} />
    ) : view === 'search' ? (
      <SearchView
        item={item}
        back={() => setView('main')}
        open_files={(tab) => {
          setFilesEntry({ tab, from: 'search' });
          setView('files');
        }}
        locate={locate}
      />
    ) : (
      <MainView item={item} open_files={() => {
          setFilesEntry({ tab: 'files', from: 'main' });
          setView('files');
        }} open_search={() => setView('search')} open_contact={(next) => {
          setContact(next);
          setView('contact');
        }} open_debug={() => {
          store.openDebug();
          if (mode === 'overlay') close();
        }} locate={locate} />
    );
  return (
    <InfoPanelShell mode={mode} aria_label="助理信息">
      {content}
    </InfoPanelShell>
  );
});

/**
 * 右侧栏外壳：与协作模式资源栏共用右侧栏位，宽度足够时并排（inline），否则以模态覆盖层显示
 * （overlay，焦点移入并在面板内循环，Escape 或点遮罩收起，关闭后交还顶栏开关）。助理与群共用。
 */
export const InfoPanelShell = observer(function InfoPanelShell({
  mode,
  aria_label,
  children,
}: {
  mode: PanelMode;
  aria_label: string;
  children: ReactNode;
}) {
  const { assistants: store } = useRootStore();
  const panel = useRef<HTMLElement>(null);
  const hidden = mode === 'hidden';
  const close = () => store.setPanelOpen(false);
  useEffect(() => {
    if (mode !== 'overlay') return;
    // 覆盖层是模态的：焦点移入面板并在面板内循环，关闭后交还给顶栏开关。
    panel.current?.focus();
    const onKey = (event: KeyboardEvent) => {
      const root = panel.current;
      if (!root) return;
      if (event.key === 'Escape') {
        event.stopPropagation();
        store.setPanelOpen(false);
        return;
      }
      if (event.key !== 'Tab') return;
      const focusable = Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE)).filter(
        (element) => !element.hidden && element.getAttribute('aria-hidden') !== 'true',
      );
      const first = focusable[0];
      const last = focusable.at(-1);
      const active = document.activeElement;
      if (!first || !last) {
        event.preventDefault();
        root.focus();
      } else if (event.shiftKey && (active === first || active === root || !root.contains(active))) {
        event.preventDefault();
        last.focus();
      } else if (!event.shiftKey && (active === last || !root.contains(active))) {
        event.preventDefault();
        first.focus();
      }
    };
    window.addEventListener('keydown', onKey);
    return () => {
      window.removeEventListener('keydown', onKey);
      document.querySelector<HTMLElement>('[data-assistant-panel-toggle]')?.focus();
    };
  }, [mode, store]);
  const aside = (
    <aside
      ref={panel}
      tabIndex={-1}
      className={styles.panel}
      data-mode={mode}
      aria-label={aria_label}
      aria-hidden={hidden || undefined}
      inert={hidden}
      data-shell-sidebar={mode === 'overlay' ? undefined : 'right'}
      data-shell-open={mode === 'overlay' ? undefined : !hidden}
      role={mode === 'overlay' ? 'dialog' : 'complementary'}
      aria-modal={mode === 'overlay' || undefined}
    >
      {!hidden && children}
    </aside>
  );
  if (mode !== 'overlay') return aside;
  return (
    <div className={styles.overlay}>
      <div className={styles.scrim} aria-hidden="true" onClick={close} />
      {aside}
    </div>
  );
});

const MainView = observer(function MainView({
  item,
  open_files,
  open_search,
  open_contact,
  open_debug,
  locate,
}: {
  item: AssistantListItem;
  open_files(): void;
  open_search(): void;
  open_contact(contact: AssistantContactSnapshot): void;
  open_debug(): void;
  locate(message_id: string): void;
}) {
  const root = useRootStore();
  const store = root.assistants;
  const online = !!store.client;
  const field_id = useId();
  const [model_open, setModelOpen] = useState(false);
  const [model_saving, setModelSaving] = useState(false);
  const [model_error, setModelError] = useState('');
  const [mute_error, setMuteError] = useState('');
  const [muting, setMuting] = useState(false);
  const app = root.local_projection.application;
  const model_picker_request = store.model_picker_request;
  useEffect(() => {
    setModelOpen(false);
    setModelError('');
  }, [item.assistant_id]);
  useEffect(() => {
    if (!model_picker_request || model_picker_request.assistant_id !== item.assistant_id) return;
    store.clearModelPickerRequest(model_picker_request.revision);
    setModelOpen(true);
  }, [model_picker_request, item.assistant_id, store]);
  const restricted = [
    item.capabilities.deny_shell && '禁止使用 Shell',
    item.capabilities.deny_file_access && '禁止读写本机文件',
  ]
    .filter(Boolean)
    .join('、');
  const default_model_display = '跟随默认（' + (app?.model_settings.default_model?.model_id ?? '未设置') + '）';
  const specialists = item.specialist_agents.map((agent) => agent.name);
  const shown = specialists.slice(0, 3).join('、') + (specialists.length > 3 ? ' 等 ' + specialists.length + ' 个' : '');
  async function setMuted(muted: boolean) {
    const client = store.client;
    if (!client || muting) return;
    setMuting(true);
    setMuteError('');
    try {
      await client.command({
        type: 'update_assistant',
        payload: { assistant_id: item.assistant_id, notifications_muted: muted },
      });
      await store.list();
    } catch (cause) {
      setMuteError(failureMessage(cause));
    } finally {
      setMuting(false);
    }
  }
  return (
    <div className={styles.scroll}>
      <section className={styles.profile} aria-label="助理资料">
        <div className={styles.identity}>
          <span className={styles.avatar}>
            <Avatar item={item} />
          </span>
          <h2 title={item.name}>{item.name}</h2>
        </div>
        <div className={styles.model_row}>
          <span className={styles.model_label}>模型：</span>
          <AssistantModel
            value={item.model_selection}
            effort={item.reasoning_effort}
            open={model_open}
            setOpen={setModelOpen}
            disabled={model_saving}
            default_display_label={default_model_display}
            trigger_class_name={styles.model_trigger}
            select={async (model_selection, reasoning_effort) => {
              const client = store.client;
              if (!client) return false;
              setModelSaving(true);
              setModelError('');
              try {
                await client.command({
                  type: 'update_assistant',
                  payload: { assistant_id: item.assistant_id, model_selection, reasoning_effort },
                });
                await store.list();
                return true;
              } catch (cause) {
                setModelError(failureMessage(cause));
                return false;
              } finally {
                setModelSaving(false);
              }
            }}
          />
        </div>
        {model_error && (
          <p role="alert" className={styles.error}>
            {model_error}
          </p>
        )}
        <p className={styles.fact} title={specialists.join('、') || undefined}>
          专业智能体：{specialists.length ? shown : '未配备'}
        </p>
        {restricted && (
          <small className={styles.tag} tabIndex={0} title={restricted} aria-label={'受限：' + restricted}>
            受限
          </small>
        )}
        <button
          type="button"
          className={styles.row_button}
          disabled={!online}
          onClick={() => store.openDialog({ kind: 'edit', id: item.assistant_id })}
        >
          <span>助理设置</span>
          <Icon name="chevron-right" size={16} />
        </button>
      </section>
      <FilesOverview item={item} open_all={open_files} locate={locate} />
      <SchedulesSection item={item} />
      <SubscriptionsSection item={item} />
      <ChannelsSection item={item} />
      <MemoryRequestsSection item={item} />
      <ContactsSection item={item} open={open_contact} />
      <section className={styles.section}>
        <button type="button" className={styles.row_button} disabled={!online} onClick={open_search}>
          <span>查找聊天内容</span>
          <Icon name="chevron-right" size={16} />
        </button>
      </section>
      <section className={styles.section}>
        <label className={styles.switch_row} htmlFor={field_id}>
          <span className={styles.switch_copy}>
            <span>消息免打扰</span>
            <small>开启后不再弹出这位助理的系统通知。</small>
          </span>
          <Checkbox
            id={field_id}
            variant="switch"
            role="switch"
            checked={item.notifications_muted}
            disabled={!online || muting}
            title={online ? undefined : '连接不可用'}
            onChange={(event) => void setMuted(event.target.checked)}
          />
        </label>
        {mute_error && (
          <p role="alert" className={styles.error}>
            {mute_error}
          </p>
        )}
      </section>
      {store.debug_switch.enabled && (
        <section className={styles.section}>
          <button type="button" className={styles.row_button} onClick={open_debug}>
            <span>调试</span>
            <Icon name="chevron-right" size={16} />
          </button>
        </section>
      )}
      <section className={styles.section}>
        <button
          type="button"
          className={styles.danger_button}
          disabled={!online}
          onClick={() => store.openDialog({ kind: 'delete', id: item.assistant_id })}
        >
          删除助理
        </button>
      </section>
    </div>
  );
});
