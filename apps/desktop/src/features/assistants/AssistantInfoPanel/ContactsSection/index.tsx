import { useCallback, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type {
  AssistantChatMessage,
  AssistantChatPage,
  AssistantContactSnapshot,
  AssistantListItem,
} from '@ez-assistant/protocol';
import { Icon } from '../../../../components/Icon';
import { InlineIconButton } from '../../../../components/InlineIconButton';
import { useRootStore } from '../../../../stores/RootStoreContext';
import { failureMessage } from '../../AssistantStore';
import { platformName } from '../ChannelsSection/display';
import { ContactMemoryView } from '../ContactMemoryView';
import { PlanList, type PlanListText } from '../SchedulesSection';
import { SubscriptionList } from '../SubscriptionsSection';
import { GroupsSection } from '../GroupsSection';
import panelStyles from '../index.module.scss';
import styles from './index.module.scss';

/** 「9月7日 19:52」；今天只显示时间。 */
export function contactTime(ms: number) {
  const at = new Date(ms);
  const time = String(at.getHours()).padStart(2, '0') + ':' + String(at.getMinutes()).padStart(2, '0');
  if (at.toDateString() === new Date().toDateString()) return time;
  return at.getMonth() + 1 + '月' + at.getDate() + '日 ' + time;
}

/** 消息的只读文字：文字原样，图片与文件以名称代替。 */
export function messageText(message: AssistantChatMessage) {
  return message.parts
    .map((part) =>
      part.type === 'text' ? part.text : (part.type === 'image' ? '[图片] ' : '[文件] ') + part.file.original_name,
    )
    .join('\n');
}

/**
 * 助理接待过的联系人和群。列表与记录都是 Host 投影，不在前端保存副本；收到联系人相关事件后重读。
 * 主人只能查看，不能在接待记录中发言。
 */
export const ContactsSection = observer(function ContactsSection({
  item,
  open,
}: {
  item: AssistantListItem;
  open(contact: AssistantContactSnapshot): void;
}) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const id = item.assistant_id;
  const revision = store.contact_revisions[id] ?? 0;
  const [contacts, setContacts] = useState<AssistantContactSnapshot[] | null>(null);
  const [error, setError] = useState('');
  const request = useRef(0);
  const load = useCallback(async () => {
    if (!client) return;
    const token = ++request.current;
    setError('');
    try {
      const { payload } = await client.command({ type: 'list_assistant_contacts', payload: { assistant_id: id } });
      if (token === request.current) setContacts(payload.contacts);
    } catch (cause) {
      if (token === request.current) setError(failureMessage(cause));
    }
  }, [client, id]);
  useEffect(() => {
    void load();
  }, [load, revision]);
  // 尚未接待过任何人时不占位；接待设置在外部渠道一行的菜单中。
  if (!error && !contacts?.length) return null;
  const groups = contacts?.filter((contact) => contact.group_reception) ?? [];
  // 只在群里说过话的人没有私聊记录，不列出。
  const people = contacts?.filter((contact) => !contact.group_reception && contact.last_message_at_ms !== null) ?? [];
  return (
    <>
      {(error || people.length > 0) && (
        <section className={panelStyles.section} aria-label="联系人">
          <header className={panelStyles.section_header}>
            <h3>联系人</h3>
          </header>
          {error ? (
            <p role="alert" className={panelStyles.error}>
              加载失败 ·{' '}
              <button type="button" className={panelStyles.link} onClick={() => void load()}>
                重试
              </button>
            </p>
          ) : (
            <ul className={styles.contacts}>
              {people.map((contact) => (
                <li key={contact.contact_id}>
                  <button type="button" className={styles.contact} onClick={() => open(contact)}>
                    <span className={styles.contact_icon} aria-hidden="true">
                      <Icon name="user" size={14} />
                    </span>
                    <span className={styles.contact_body}>
                      <span className={styles.contact_name}>{contact.display_name}</span>
                      <small>
                        {platformName[contact.platform]}
                        {contact.last_message_at_ms !== null && ' · ' + contactTime(contact.last_message_at_ms)}
                      </small>
                    </span>
                    <Icon name="chevron-right" size={16} />
                  </button>
                </li>
              ))}
            </ul>
          )}
        </section>
      )}
      {!error && groups.length > 0 && (
        <GroupsSection item={item} groups={groups} open={open} on_changed={setContacts} />
      )}
    </>
  );
});

/** 单页条数取 `get_assistant_chat` 支持的最大值，减少上滑补页频次。 */
const PAGE = 100;
/** 距离顶部不足该像素时触发上滑懒加载更早记录。 */
const TOP_LOAD_THRESHOLD = 120;
/** 距离底部不足该像素时视为仍在底部，新来消息自动跟随到底部。 */
const BOTTOM_FOLLOW_THRESHOLD = 48;

function mergeMessages(
  existing: readonly AssistantChatMessage[],
  incoming: readonly AssistantChatMessage[],
): AssistantChatMessage[] {
  const by_id = new Map<string, AssistantChatMessage>();
  for (const message of existing) by_id.set(message.message_id, message);
  for (const message of incoming) by_id.set(message.message_id, message);
  return [...by_id.values()].sort((a, b) => a.sequence - b.sequence);
}

type ScrollSnapshot = {
  first?: string;
  last?: string;
  anchor?: string;
  offset: number;
  scroll_height: number;
};

function captureAnchor(el: HTMLDivElement): Pick<ScrollSnapshot, 'anchor' | 'offset' | 'scroll_height'> {
  const viewport_top = el.getBoundingClientRect().top;
  const visible = Array.from(el.querySelectorAll<HTMLElement>('[data-message-id]')).find(
    (node) => node.getBoundingClientRect().bottom > viewport_top,
  );
  return {
    anchor: visible?.dataset.messageId,
    offset: visible ? visible.getBoundingClientRect().top - viewport_top : 0,
    scroll_height: el.scrollHeight,
  };
}

const TAB_LABELS = { records: '接待记录', memory: '分身记忆', schedules: '定时任务', subscriptions: '订阅' } as const;

/** 分身为这位联系人（或这个群）建立的定时任务；主人只能暂停、恢复或删除（v0.37.2 F02）。 */
function contactScheduleText(group: boolean): PlanListText {
  const who = group ? '这个群' : '这位联系人';
  return {
    noun: '任务',
    title: '定时任务',
    empty: `分身还没有为${who}建立定时任务`,
    note: `任务由${who}通过对话交给分身；修改内容需${who}重新提出。`,
    removed: '分身不会再按此任务执行。',
  };
}

/** 某位联系人或某个群的接待记录，只读；打开时滚到底部，上滑近顶懒加载更早分页。 */
export const ContactChatView = observer(function ContactChatView({
  item,
  contact,
  back,
}: {
  item: AssistantListItem;
  contact: AssistantContactSnapshot;
  back(): void;
}) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const revision = store.contact_revisions[item.assistant_id] ?? 0;
  const [messages, setMessages] = useState<AssistantChatMessage[] | null>(null);
  const [cursor, setCursor] = useState<number | null>(null);
  const [loading_older, setLoadingOlder] = useState(false);
  const [error, setError] = useState('');
  const [older_error, setOlderError] = useState('');
  // 接待记录、分身记忆、定时任务与订阅四页；记录区切走时只隐藏，保留滚动位置与已读分页。
  const [tab, setTab] = useState<keyof typeof TAB_LABELS>('records');
  const scroller = useRef<HTMLDivElement>(null);
  const scope = useRef(0);
  const latest_req = useRef(0);
  const messages_ref = useRef<AssistantChatMessage[] | null>(null);
  const cursor_ref = useRef<number | null>(null);
  const loading_older_ref = useRef(false);
  const older_error_ref = useRef('');
  const previous = useRef<ScrollSnapshot | null>(null);
  const following = useRef(true);
  const last_top = useRef(0);

  messages_ref.current = messages;
  cursor_ref.current = cursor;
  older_error_ref.current = older_error;

  useEffect(() => {
    scope.current += 1;
    latest_req.current = 0;
    loading_older_ref.current = false;
    previous.current = null;
    following.current = true;
    last_top.current = 0;
    messages_ref.current = null;
    cursor_ref.current = null;
    older_error_ref.current = '';
    setMessages(null);
    setCursor(null);
    setLoadingOlder(false);
    setError('');
    setOlderError('');
    setTab('records');
  }, [client, item.assistant_id, contact.contact_id]);

  const loadLatest = useCallback(async () => {
    if (!client) return;
    const current_scope = scope.current;
    const token = ++latest_req.current;
    const is_initial = messages_ref.current === null;
    const previous_newest = messages_ref.current?.at(-1)?.sequence;
    if (is_initial) setError('');
    try {
      let next_cursor: number | null = null;
      const incoming: AssistantChatMessage[] = [];
      do {
        const before_sequence: number | null = next_cursor;
        const page: AssistantChatPage = (
          await client.command({
            type: 'get_assistant_chat',
            payload: {
              assistant_id: item.assistant_id,
              contact_id: contact.contact_id,
              before_sequence,
              limit: PAGE,
            },
          })
        ).payload;
        if (scope.current !== current_scope || latest_req.current !== token) return;
        incoming.push(...page.messages);
        next_cursor = page.next_cursor;
      } while (previous_newest !== undefined && next_cursor !== null && next_cursor > previous_newest + 1);

      setMessages((current) => mergeMessages(current ?? [], incoming));
      if (is_initial || previous_newest === undefined) setCursor(next_cursor);
      setError('');
    } catch (cause) {
      if (scope.current === current_scope && latest_req.current === token && messages_ref.current === null) {
        setError(failureMessage(cause));
      }
    }
  }, [client, item.assistant_id, contact.contact_id]);

  const loadEarlier = useCallback(async () => {
    const before_sequence = cursor_ref.current;
    if (!client || before_sequence === null || loading_older_ref.current) return;
    const current_scope = scope.current;
    const el = scroller.current;
    if (el && previous.current) {
      previous.current = { ...previous.current, ...captureAnchor(el) };
    }
    loading_older_ref.current = true;
    setLoadingOlder(true);
    setOlderError('');
    try {
      const { payload } = await client.command({
        type: 'get_assistant_chat',
        payload: {
          assistant_id: item.assistant_id,
          contact_id: contact.contact_id,
          before_sequence,
          limit: PAGE,
        },
      });
      if (scope.current !== current_scope) return;
      setMessages((current) => mergeMessages(current ?? [], payload.messages));
      setCursor(payload.next_cursor);
    } catch (cause) {
      if (scope.current === current_scope) setOlderError(failureMessage(cause));
    } finally {
      if (scope.current === current_scope) {
        loading_older_ref.current = false;
        setLoadingOlder(false);
      }
    }
  }, [client, item.assistant_id, contact.contact_id]);

  useEffect(() => {
    void loadLatest();
  }, [loadLatest, revision]);

  const first_id = messages?.[0]?.message_id;
  const latest_id = messages?.at(-1)?.message_id;
  const loaded = messages !== null;

  useLayoutEffect(() => {
    const el = scroller.current;
    if (!el || !loaded) return;
    const old = previous.current;
    if (!old) {
      following.current = true;
      el.scrollTop = el.scrollHeight;
      last_top.current = el.scrollTop;
    } else if (old.first && old.first !== first_id) {
      // 上滑补页把更早消息插到顶部时，优先按锚点消息补偿偏移，无布局矩形时按总高度差补偿。
      const anchor_el = old.anchor
        ? Array.from(el.querySelectorAll<HTMLElement>('[data-message-id]')).find(
            (node) => node.dataset.messageId === old.anchor,
          )
        : undefined;
      const anchor_delta = anchor_el
        ? anchor_el.getBoundingClientRect().top - el.getBoundingClientRect().top - old.offset
        : 0;
      if (anchor_delta !== 0) el.scrollTop += anchor_delta;
      else if (el.scrollHeight > old.scroll_height) el.scrollTop += el.scrollHeight - old.scroll_height;
      last_top.current = el.scrollTop;
    } else if (following.current) {
      el.scrollTop = el.scrollHeight;
      last_top.current = el.scrollTop;
    }
    previous.current = { first: first_id, last: latest_id, ...captureAnchor(el) };
  }, [first_id, latest_id, loaded]);

  useEffect(() => {
    const el = scroller.current;
    if (!el || typeof ResizeObserver === 'undefined') return;
    const observer = new ResizeObserver(() => {
      if (previous.current && following.current) {
        el.scrollTop = el.scrollHeight;
        last_top.current = el.scrollTop;
      }
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const handleScroll = () => {
    const el = scroller.current;
    if (!el || !loaded) return;
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
    const near_bottom = distance < BOTTOM_FOLLOW_THRESHOLD;
    following.current = near_bottom || (following.current && el.scrollTop >= last_top.current);
    last_top.current = el.scrollTop;
    if (previous.current) {
      previous.current = { ...previous.current, ...captureAnchor(el) };
    }
    if (
      el.scrollTop <= TOP_LOAD_THRESHOLD &&
      cursor_ref.current !== null &&
      !loading_older_ref.current &&
      !older_error_ref.current
    ) {
      void loadEarlier();
    }
  };

  const title =
    tab === 'records'
      ? `与「${contact.display_name}」的接待记录`
      : tab === 'memory'
        ? `「${contact.display_name}」的分身记忆`
        : `「${contact.display_name}」的${TAB_LABELS[tab]}`;
  return (
    <div className={panelStyles.subview}>
      <header className={`${panelStyles.subview_header} ${styles.records_header}`}>
        <InlineIconButton icon="chevron-left" label="返回助理信息" onClick={back} />
        <h2 title={title}>{title}</h2>
        {tab === 'records' && <span className={styles.readonly_badge}>只读</span>}
      </header>
      <div className={panelStyles.segments} role="tablist" aria-label="联系人详情">
        {(['records', 'memory', 'schedules', 'subscriptions'] as const).map((value) => (
          <button
            key={value}
            type="button"
            role="tab"
            aria-selected={tab === value}
            className={panelStyles.segment}
            onClick={() => setTab(value)}
          >
            {TAB_LABELS[value]}
          </button>
        ))}
      </div>
      {tab === 'memory' && <ContactMemoryView key={contact.contact_id} item={item} contact={contact} />}
      {tab === 'schedules' && (
        <div className={panelStyles.scroll}>
          <section className={panelStyles.section} aria-label="定时任务">
            <PlanList
              key={contact.contact_id}
              owner={{ kind: 'contact', assistant_id: item.assistant_id, contact_id: contact.contact_id }}
              refresh={revision}
              text={contactScheduleText(!!contact.group_reception)}
            />
          </section>
        </div>
      )}
      {tab === 'subscriptions' && (
        <div className={panelStyles.scroll}>
          <section className={panelStyles.section} aria-label="订阅">
            <SubscriptionList
              key={contact.contact_id}
              assistant_id={item.assistant_id}
              contact_id={contact.contact_id}
              empty={`本机程序可以通过订阅把事件推送给${contact.group_reception ? '这个群' : '这位联系人'}的分身`}
            />
          </section>
        </div>
      )}
      <div
        ref={scroller}
        hidden={tab !== 'records'}
        className={`${panelStyles.scroll} ${styles.records_scroll}`}
        onScroll={handleScroll}
      >
        {error ? (
          <p role="alert" className={panelStyles.error}>
            {error}
          </p>
        ) : messages === null ? (
          <div className={styles.records_loading}>
            <div className={panelStyles.skeleton} role="status" aria-label="正在读取接待记录" />
          </div>
        ) : !messages.length ? (
          <p className={panelStyles.muted}>还没有往来。</p>
        ) : (
          <div className={styles.records_content}>
            {loading_older && (
              <p className={styles.records_status} role="status">
                正在加载更早记录…
              </p>
            )}
            {older_error && (
              <p className={styles.records_older_error} role="alert">
                <span>更早记录加载失败：{older_error}</span>
                <button type="button" className={panelStyles.link} onClick={() => void loadEarlier()}>
                  重试
                </button>
              </p>
            )}
            <ol className={styles.records} aria-label="接待记录">
              {messages.map((message) => {
                let sender = contact.display_name;
                if (message.sender === 'assistant') sender = item.name;
                else if (contact.group_reception) sender = message.speaker?.display_name ?? '主人';
                return (
                  <li
                    key={message.message_id}
                    className={styles.record}
                    data-sender={message.sender}
                    data-message-id={message.message_id}
                  >
                    <small className={styles.record_meta}>
                      <span className={styles.record_sender}>{sender}</span>
                      <time className={styles.record_time}>{contactTime(message.created_at_ms)}</time>
                    </small>
                    <div className={styles.record_bubble}>
                      <p>{messageText(message)}</p>
                    </div>
                  </li>
                );
              })}
            </ol>
            <p className={styles.records_footer}>接待记录只读；助理按接待设置独立答复{contact.group_reception ? '这个群' : '这位联系人'}。</p>
          </div>
        )}
      </div>
    </div>
  );
});
