import { Fragment, useEffect, useRef, useState, type ReactNode } from 'react';
import { observer } from 'mobx-react-lite';
import type { AssistantChatFile, AssistantChatSearchHit, AssistantListItem } from '@ez-assistant/protocol';
import { formatBytes } from '../../../components/ComposerAttachmentDetail';
import { Icon } from '../../../components/Icon';
import { InlineIconButton } from '../../../components/InlineIconButton';
import { useRootStore } from '../../../stores/RootStoreContext';
import { Avatar } from '../AssistantList';
import { chatFilesPath, failureMessage } from '../AssistantStore';
import { isChatImage, useChatThumbnail } from '../ChatFile';
import styles from './index.module.scss';

const DEBOUNCE_MS = 300;
const PAGE = 20;

/** 按 ASCII 不区分大小写标出关键字，与 Runtime 的匹配口径一致。 */
function highlight(text: string, query: string): ReactNode {
  const needle = query.toLowerCase();
  if (!needle) return text;
  const lower = text.toLowerCase();
  const parts: ReactNode[] = [];
  let from = 0;
  let at = lower.indexOf(needle);
  while (at >= 0) {
    parts.push(text.slice(from, at));
    parts.push(<mark key={at}>{text.slice(at, at + needle.length)}</mark>);
    from = at + needle.length;
    at = lower.indexOf(needle, from);
  }
  parts.push(text.slice(from));
  return parts.map((part, index) => <Fragment key={index}>{part}</Fragment>);
}

/** 「9月7日 19:52」；非今年的消息带上年份。 */
function timeLabel(ms: number) {
  const at = new Date(ms);
  const year = at.getFullYear() === new Date().getFullYear() ? '' : at.getFullYear() + '年';
  return year + (at.getMonth() + 1) + '月' + at.getDate() + '日 ' + String(at.getHours()).padStart(2, '0') + ':'
    + String(at.getMinutes()).padStart(2, '0');
}

/** 命中的附件：图片显示缩略图，其他文件显示文件卡片；文件名中的关键字同样标出。 */
function HitFile({ id, file, query }: { id: string; file: AssistantChatFile; query: string }) {
  const image = isChatImage(file);
  const [thumbnail] = useChatThumbnail(chatFilesPath(id), file, image);
  if (image) {
    return (
      <span className={styles.hit_image}>
        <span className={styles.hit_thumb}>
          {thumbnail ? <img alt="" src={thumbnail} /> : <Icon name="image" size={18} />}
        </span>
        <span className={styles.hit_file_name}>{highlight(file.original_name, query)}</span>
      </span>
    );
  }
  return (
    <span className={styles.hit_card}>
      <span className={styles.hit_card_icon}>
        <Icon name="file" size={18} />
      </span>
      <span className={styles.hit_card_text}>
        <span className={styles.hit_file_name}>{highlight(file.original_name, query)}</span>
        <small>{formatBytes(file.size_bytes)}</small>
      </span>
    </span>
  );
}

/** 搜索状态在返回主视图后仍保留，下次进入时恢复。 */
const remembered = new Map<string, { query: string; scroll: number }>();

export const SearchView = observer(function SearchView({
  item,
  back,
  open_files,
  locate,
}: {
  item: AssistantListItem;
  back(): void;
  open_files(tab: 'files' | 'images'): void;
  locate(message_id: string): void;
}) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const id = item.assistant_id;
  const saved = remembered.get(id);
  const [query, setQuery] = useState(saved?.query ?? '');
  const [submitted, setSubmitted] = useState(saved?.query.trim() ?? '');
  const [hits, setHits] = useState<AssistantChatSearchHit[]>([]);
  const [cursor, setCursor] = useState<number | null>(null);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState('');
  const [selected, setSelected] = useState(-1);
  const input = useRef<HTMLInputElement>(null);
  const scroller = useRef<HTMLDivElement>(null);
  const sentinel = useRef<HTMLDivElement>(null);
  const request = useRef(0);
  useEffect(() => input.current?.focus(), []);
  useEffect(() => {
    const timer = setTimeout(() => setSubmitted(query.trim()), DEBOUNCE_MS);
    return () => clearTimeout(timer);
  }, [query]);
  async function search(text: string, before: number | null) {
    if (!client || !text) return;
    const token = ++request.current;
    setLoading(true);
    setError('');
    try {
      const result = await client.command({
        type: 'search_assistant_chat',
        payload: { assistant_id: id, query: text, limit: PAGE, ...(before ? { before_sequence: before } : {}) },
      });
      if (token !== request.current) return;
      setHits((previous) => (before ? [...previous, ...result.payload.hits] : result.payload.hits));
      setCursor(result.payload.next_cursor);
      if (!before && saved?.scroll && scroller.current) {
        requestAnimationFrame(() => {
          if (scroller.current) scroller.current.scrollTop = saved.scroll;
        });
      }
    } catch (cause) {
      if (token === request.current) setError(failureMessage(cause));
    } finally {
      if (token === request.current) setLoading(false);
    }
  }
  useEffect(() => {
    setSelected(-1);
    if (!submitted) {
      request.current += 1;
      setHits([]);
      setCursor(null);
      setError('');
      setLoading(false);
      return;
    }
    void search(submitted, null);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [submitted, client, id]);
  useEffect(() => {
    const target = sentinel.current;
    if (!target || cursor === null) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting) && !loading) void search(submitted, cursor);
    });
    observer.observe(target);
    return () => observer.disconnect();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cursor, loading, submitted]);
  function open(hit: AssistantChatSearchHit) {
    remembered.set(id, { query, scroll: scroller.current?.scrollTop ?? 0 });
    locate(hit.message_id);
  }
  function remember() {
    remembered.set(id, { query, scroll: scroller.current?.scrollTop ?? 0 });
  }
  function leave() {
    remember();
    back();
  }
  return (
    <div className={styles.subview}>
      <header className={styles.subview_header}>
        <InlineIconButton icon="chevron-left" label="返回助理信息" onClick={leave} />
        <h2>与「{item.name}」的聊天记录</h2>
      </header>
      <div className={styles.search_box}>
        <Icon name="search" size={14} />
        <input
          ref={input}
          type="search"
          aria-label="搜索消息和文件名"
          placeholder="搜索消息和文件名"
          value={query}
          maxLength={100}
          onChange={(event) => setQuery(event.target.value)}
          onKeyDown={(event) => {
            if (event.key === 'Enter' && !event.nativeEvent.isComposing) {
              if (selected >= 0 && hits[selected]) open(hits[selected]);
              else setSubmitted(query.trim());
            } else if (event.key === 'ArrowDown') {
              event.preventDefault();
              setSelected((n) => Math.min(hits.length - 1, n + 1));
            } else if (event.key === 'ArrowUp') {
              event.preventDefault();
              setSelected((n) => Math.max(-1, n - 1));
            }
          }}
        />
        {query && (
          <button
            type="button"
            className={styles.search_clear}
            aria-label="清除搜索"
            onClick={() => {
              setQuery('');
              setSubmitted('');
              input.current?.focus();
            }}
          >
            <Icon name="x" size={12} />
          </button>
        )}
      </div>
      <nav className={styles.search_kinds} aria-label="按类型查看">
        {(['files', 'images'] as const).map((tab) => (
          <button
            key={tab}
            type="button"
            onClick={() => {
              remember();
              open_files(tab);
            }}
          >
            {tab === 'files' ? '文件' : '图片'}
          </button>
        ))}
      </nav>
      <div ref={scroller} className={styles.scroll}>
        {error ? (
          <p role="alert" className={styles.error}>
            搜索失败 ·{' '}
            <button type="button" className={styles.link} onClick={() => void search(submitted, null)}>
              重试
            </button>
          </p>
        ) : !submitted ? null : !loading && !hits.length ? (
          <p className={styles.muted}>没有找到相关内容</p>
        ) : (
          <ul className={styles.hits} role="listbox" aria-label="搜索结果">
            {hits.map((hit, index) => (
              <li key={hit.message_id} role="option" aria-selected={index === selected}>
                <button type="button" className={styles.hit} onClick={() => open(hit)}>
                  {hit.sender === 'assistant' ? (
                    <Avatar item={item} />
                  ) : (
                    <span className={styles.hit_owner}>
                      <Icon name="user" size={17} />
                    </span>
                  )}
                  <span className={styles.hit_body}>
                    <span className={styles.hit_meta}>
                      <span>{hit.sender === 'assistant' ? item.name : '我'}</span>
                      <time>{timeLabel(hit.created_at_ms)}</time>
                    </span>
                    {hit.excerpt && <span className={styles.hit_text}>{highlight(hit.excerpt, submitted)}</span>}
                    {hit.file && <HitFile id={id} file={hit.file} query={submitted} />}
                    <span className={styles.hit_locate} aria-hidden="true">
                      定位到聊天位置
                    </span>
                  </span>
                </button>
              </li>
            ))}
          </ul>
        )}
        {loading && (
          <p className={styles.muted} role="status">
            正在搜索…
          </p>
        )}
        <div ref={sentinel} className={styles.sentinel} />
      </div>
    </div>
  );
});
