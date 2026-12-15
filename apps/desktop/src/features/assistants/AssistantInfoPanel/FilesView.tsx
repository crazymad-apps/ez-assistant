import { useCallback, useEffect, useRef, useState } from 'react';
import { observer } from 'mobx-react-lite';
import type {
  AssistantChatFileCursor,
  AssistantChatFileEntry,
  AssistantListItem,
} from '@ez-assistant/protocol';
import { Icon } from '../../../components/Icon';
import { InlineIconButton } from '../../../components/InlineIconButton';
import { useRootStore } from '../../../stores/RootStoreContext';
import { chatFilesPath, failureMessage } from '../AssistantStore';
import { ChatFile, ChatFileRow } from '../ChatFile';
import styles from './index.module.scss';

const OVERVIEW_PAGE = 60;
const FULL_PAGE = 60;
const OVERVIEW_IMAGES = 8;
const OVERVIEW_FILES = 3;

export function isImage(entry: AssistantChatFileEntry) {
  return (entry.file.media_type ?? '').startsWith('image/');
}

function dateLabel(ms: number) {
  const date = new Date(ms);
  return date.getMonth() + 1 + '/' + date.getDate();
}

function monthLabel(ms: number) {
  const date = new Date(ms);
  return date.getFullYear() + '年' + (date.getMonth() + 1) + '月';
}

/** 读取私聊文件分页；私聊有新消息时从头重读，保证新交付的文件出现在最前面。 */
function useChatFiles(id: string, images_only: boolean, limit: number) {
  const { assistants: store } = useRootStore();
  const client = store.client;
  const latest = store.chat(id).messages.at(-1)?.sequence;
  const [entries, setEntries] = useState<AssistantChatFileEntry[]>([]);
  const [cursor, setCursor] = useState<AssistantChatFileCursor | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState('');
  const [reload, setReload] = useState(0);
  const request = useRef(0);
  const read = useCallback(
    async (before: AssistantChatFileCursor | null) => {
      if (!client) return;
      const token = ++request.current;
      setLoading(true);
      setError('');
      try {
        const result = await client.command({
          type: 'list_assistant_chat_files',
          payload: { assistant_id: id, images_only, limit, ...(before ? { before } : {}) },
        });
        if (token !== request.current) return;
        setEntries((previous) => (before ? [...previous, ...result.payload.files] : result.payload.files));
        setCursor(result.payload.next_cursor);
      } catch (cause) {
        if (token === request.current) setError(failureMessage(cause));
      } finally {
        if (token === request.current) setLoading(false);
      }
    },
    [client, id, images_only, limit],
  );
  useEffect(() => {
    void read(null);
  }, [read, latest, reload]);
  return {
    entries,
    loading,
    error,
    more: cursor !== null,
    loadMore: () => {
      if (cursor && !loading) void read(cursor);
    },
    retry: () => setReload((n) => n + 1),
  };
}

function Tile({ id, entry, locate }: { id: string; entry: AssistantChatFileEntry; locate(message_id: string): void }) {
  return (
    <div className={styles.tile}>
      <ChatFile files_path={chatFilesPath(id)} file={entry.file} inline />
      <InlineIconButton
        className={styles.tile_locate}
        icon="locate"
        size={14}
        label={'定位到消息 ' + entry.file.original_name}
        onClick={() => locate(entry.message_id)}
      />
    </div>
  );
}

function FileRow({ id, entry, locate }: { id: string; entry: AssistantChatFileEntry; locate(message_id: string): void }) {
  return (
    <li>
      <ChatFileRow files_path={chatFilesPath(id)} file={entry.file}
        meta={(entry.sender === 'owner' ? '我' : '助理') + ' · ' + dateLabel(entry.created_at_ms)}
        actions={<InlineIconButton icon="locate" size={15} label={'定位到消息 ' + entry.file.original_name}
          onClick={() => locate(entry.message_id)} />} />
    </li>
  );
}

export const FilesOverview = observer(function FilesOverview({
  item,
  open_all,
  locate,
}: {
  item: AssistantListItem;
  open_all(): void;
  locate(message_id: string): void;
}) {
  const id = item.assistant_id;
  const files = useChatFiles(id, false, OVERVIEW_PAGE);
  const images = files.entries.filter(isImage).slice(0, OVERVIEW_IMAGES);
  const others = files.entries.filter((entry) => !isImage(entry)).slice(0, OVERVIEW_FILES);
  return (
    <section className={styles.section} aria-label="文件与图片">
      <header className={styles.section_header}>
        <h3>文件与图片</h3>
        {files.entries.length > 0 && (
          <button type="button" className={styles.link} onClick={open_all}>
            全部
            <Icon name="chevron-right" size={14} />
          </button>
        )}
      </header>
      {files.error ? (
        <p role="alert" className={styles.error}>
          加载失败 ·{' '}
          <button type="button" className={styles.link} onClick={files.retry}>
            重试
          </button>
        </p>
      ) : files.loading && !files.entries.length ? (
        <div className={styles.skeleton} role="status" aria-label="正在读取文件" />
      ) : !images.length && !others.length ? (
        <p className={styles.muted}>还没有文件</p>
      ) : (
        <>
          {images.length > 0 && (
            <div className={styles.grid}>
              {images.map((entry) => (
                <Tile key={entry.file.file_id} id={id} entry={entry} locate={locate} />
              ))}
            </div>
          )}
          {others.length > 0 && (
            <ul className={styles.file_list}>
              {others.map((entry) => (
                <FileRow key={entry.file.file_id} id={id} entry={entry} locate={locate} />
              ))}
            </ul>
          )}
        </>
      )}
    </section>
  );
});

/** 「全部」二级视图：文件与图片两个分段，按月份分组，滚动到底部自动加载更多。 */
export const FilesView = observer(function FilesView({
  item,
  initial_tab = 'files',
  back,
  locate,
}: {
  item: AssistantListItem;
  initial_tab?: 'files' | 'images';
  back(): void;
  locate(message_id: string): void;
}) {
  const id = item.assistant_id;
  const [tab, setTab] = useState<'files' | 'images'>(initial_tab);
  const files = useChatFiles(id, tab === 'images', FULL_PAGE);
  // 文件分段排除图片；分页按服务端顺序继续，短页由滚动触发补读。
  const visible = tab === 'images' ? files.entries : files.entries.filter((entry) => !isImage(entry));
  const sentinel = useRef<HTMLDivElement>(null);
  const { more, loadMore } = files;
  useEffect(() => {
    const target = sentinel.current;
    if (!target || !more) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries.some((entry) => entry.isIntersecting)) loadMore();
    });
    observer.observe(target);
    return () => observer.disconnect();
  }, [more, loadMore, visible.length]);
  const groups = new Map<string, AssistantChatFileEntry[]>();
  for (const entry of visible) {
    const key = monthLabel(entry.created_at_ms);
    groups.set(key, [...(groups.get(key) ?? []), entry]);
  }
  return (
    <div className={styles.subview}>
      <header className={styles.subview_header}>
        <InlineIconButton icon="chevron-left" label="返回助理信息" onClick={back} />
        <h2>文件与图片</h2>
      </header>
      <div className={styles.segments} role="tablist" aria-label="文件类型">
        {(['files', 'images'] as const).map((value) => (
          <button
            key={value}
            type="button"
            role="tab"
            aria-selected={tab === value}
            className={styles.segment}
            onClick={() => setTab(value)}
          >
            {value === 'files' ? '文件' : '图片'}
          </button>
        ))}
      </div>
      <div className={styles.scroll}>
        {[...groups].map(([month, entries]) => (
          <section key={month} className={styles.month} aria-label={month}>
            <h3>{month}</h3>
            {tab === 'images' ? (
              <div className={styles.grid}>
                {entries.map((entry) => (
                  <Tile key={entry.file.file_id} id={id} entry={entry} locate={locate} />
                ))}
              </div>
            ) : (
              <ul className={styles.file_list}>
                {entries.map((entry) => (
                  <FileRow key={entry.file.file_id} id={id} entry={entry} locate={locate} />
                ))}
              </ul>
            )}
          </section>
        ))}
        {files.error && (
          <p role="alert" className={styles.error}>
            加载失败 ·{' '}
            <button type="button" className={styles.link} onClick={files.retry}>
              重试
            </button>
          </p>
        )}
        {files.loading && <p className={styles.muted} role="status">正在读取…</p>}
        {!files.loading && !files.error && !visible.length && !files.more && (
          <p className={styles.muted}>{tab === 'images' ? '还没有图片' : '还没有文件'}</p>
        )}
        <div ref={sentinel} className={styles.sentinel} />
      </div>
    </div>
  );
});
