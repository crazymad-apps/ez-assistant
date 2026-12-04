import { Fragment, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { runInAction } from 'mobx';
import { observer } from 'mobx-react-lite';
import type { AssistantChatPart, AssistantListItem } from '@ez-assistant/protocol';
import { Button } from '../../components/Button';
import { copyText } from '../../platform/clipboard';
import { Icon } from '../../components/Icon';
import { Tooltip } from '../../components/Tooltip';
import { useInputMethodGuard } from '../../components/InputMethodGuard';
import { ComposerAttachmentButton, ComposerPrimaryButton, ComposerTextarea, composerStyles } from '../../components/MessageComposer';
import { ConnectionNotice } from '../../components/ConnectionNotice';
import { useRootStore } from '../../stores/RootStoreContext';
import { SessionNavigation } from '../sessions/SessionNavigation';
import { AssistantModel, Avatar } from './AssistantList';
import { AssistantDraftAttachment } from './AssistantDraftAttachment';
import { failureMessage, chatExcerpt } from './AssistantStore';
import { ChatFile } from './ChatFile';
import { ConfirmationsBar } from './ConfirmationsBar';
import { DeliveryNote } from './DeliveryNote';
import { MarkdownContent } from '../../components/MarkdownContent';
import { useAppearance } from '../../stores/AppearanceContext';
import { platformName } from './AssistantInfoPanel/ChannelsSection/display';
import styles from './assistant.module.scss';

export const AssistantView = observer(function AssistantView() {
  const root = useRootStore();
  const store = root.assistants;
  const item = store.active;
  const [model_open, setModelOpen] = useState(false);
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState('');
  useEffect(() => {
    setError('');
    setModelOpen(false);
  }, [item?.assistant_id]);
  const restricted =
    item &&
    [item.capabilities.deny_shell && '禁止使用 Shell', item.capabilities.deny_file_access && '禁止读写本机文件']
      .filter(Boolean)
      .join('、');
  const online = root.local_connection.state === 'connected';
  return (
    <section className={styles.view} aria-label="助理私聊">
      <header className={styles.header} data-tauri-drag-region="deep">
        {!root.navigation.effective_left_sidebar_open && (
          <SessionNavigation assistant_mode sidebar_open={false} on_toggle={() => root.toggleLeftSidebar()} />
        )}
        {item && !store.deleted ? (
          <>
            <h1 title={item.name}>{item.name}</h1>
            {restricted && (
              <small tabIndex={0} title={restricted} aria-label={restricted}>
                受限
              </small>
            )}
            <AssistantModel
              value={item.model_selection}
              open={model_open}
              setOpen={setModelOpen}
              disabled={saving}
              select={async (model_selection) => {
                const client = store.client;
                if (!client) return false;
                setSaving(true);
                setError('');
                try {
                  await client.command({
                    type: 'update_assistant',
                    payload: { assistant_id: item.assistant_id, model_selection },
                  });
                  await store.list();
                  return true;
                } catch (cause) {
                  setError(failureMessage(cause));
                  return false;
                } finally {
                  setSaving(false);
                }
              }}
            />
            <div className={styles.spacer} />
            {/* 助理设置入口移到右侧栏资料区块；列表右键菜单仍可直接打开设置。 */}
            <Button
              aria-label={store.panel_open ? '收起助理信息' : '展开助理信息'}
              title={store.panel_open ? '收起助理信息' : '展开助理信息'}
              aria-pressed={store.panel_open}
              variant="text"
              iconOnly
              data-assistant-panel-toggle
              onClick={() => store.setPanelOpen(!store.panel_open)}
            >
              <Icon name="sidebar-right" size={16} />
            </Button>
          </>
        ) : (
          <h1>助理</h1>
        )}
      </header>
      {!online && (
        <ConnectionNotice>
          Runtime 连接不可用，当前内容为上次快照。<button onClick={() => root.retryLocalConnection()}>重新连接</button>
        </ConnectionNotice>
      )}
      {(error || store.notice) && (
        <p role="status" className={styles.notice}>
          {error || store.notice}
        </p>
      )}
      {store.deleted ? (
        <div className={styles.empty}>
          <h2>该助理已被删除</h2>
          <Button onClick={() => store.select(store.items[0]?.assistant_id ?? null)}>返回助理列表</Button>
        </div>
      ) : item ? (
        <Chat key={item.assistant_id} item={item} change_model={() => setModelOpen(true)} />
      ) : store.loading ? (
        <div className={styles.empty} role="status">
          正在读取助理…
        </div>
      ) : store.error ? (
        <div className={styles.empty}>
          <p role="alert">{store.error}</p>
          <Button onClick={store.list}>重试</Button>
        </div>
      ) : (
        <div className={styles.empty}>
          <Icon name="bot" size={32} />
          <h2>还没有助理</h2>
          <p>助理会替你安排和跟进工作，你只需要像聊天一样交代</p>
          <Button variant="primary" disabled={!online} onClick={() => store.openDialog({ kind: 'create' })}>
            新建助理
          </Button>
        </div>
      )}
    </section>
  );
});


const Chat = observer(function Chat({ item, change_model }: { item: AssistantListItem; change_model(): void }) {
  const { assistants: store } = useRootStore();
  const id = item.assistant_id;
  const chat = store.chat(id);
  const log = useRef<HTMLDivElement>(null);
  const dock = useRef<HTMLDivElement>(null);
  const composer = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const input_method = useInputMethodGuard();
  const image_input = useRef<HTMLInputElement>(null);
  const file_input = useRef<HTMLInputElement>(null);
  const previous = useRef<{ first?: string; last?: string; anchor?: string; offset?: number } | null>(null);
  const following = useRef(true);
  const last_top = useRef(0);
  const [new_message, setNewMessage] = useState(false);
  // 离开底部超过一屏的三分之一后显示「返回最新」。
  const [away, setAway] = useState(false);
  const [highlight, setHighlight] = useState('');
  const [copy_error, setCopyError] = useState('');
  const [drag, setDrag] = useState(false);
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    void store.refresh(id);
    return () => {
      mounted.current = false;
    };
  }, [store, id]);
  useEffect(() => {
    const viewport = log.current;
    if (!viewport) return;
    // 操作条跟随实际命中的气泡或卡片，切窗后 WebView 可能仍保留旧的 :hover 和焦点。
    let hovered: HTMLElement | null = null;
    const clearHover = () => {
      hovered?.removeAttribute('data-pointer-actions');
      hovered = null;
    };
    const reset = () => {
      clearHover();
      viewport.removeAttribute('data-keyboard-actions');
    };
    const rowAt = (target: EventTarget | null) => {
      const content = target instanceof Element && viewport.contains(target)
        ? target.closest(`.${styles.bubble_row}, .${styles.bubble}, .${styles.file}, .${styles.inline_image}`) : null;
      return content?.closest<HTMLElement>('[data-chat-id]') ?? null;
    };
    const usePointer = (event: PointerEvent) => {
      if (!document.hasFocus()) return;
      const row = rowAt(event.target);
      if (row === hovered && !viewport.hasAttribute('data-keyboard-actions')) return;
      reset();
      hovered = row;
      hovered?.setAttribute('data-pointer-actions', '');
    };
    const useKeyboard = (event: KeyboardEvent) => {
      if (document.hasFocus() && !event.metaKey && !event.altKey && !event.ctrlKey) {
        clearHover();
        viewport.setAttribute('data-keyboard-actions', '');
      }
    };
    const controller = new AbortController();
    const options = { signal: controller.signal, capture: true };
    document.addEventListener('pointermove', usePointer, options);
    document.addEventListener('pointerdown', usePointer, options);
    document.addEventListener('keydown', useKeyboard, options);
    document.addEventListener('pointercancel', reset, options);
    viewport.addEventListener('pointerleave', clearHover, { signal: controller.signal });
    viewport.addEventListener('pointerout', (event) => {
      if (hovered && rowAt(event.relatedTarget) !== hovered) clearHover();
    }, options);
    document.addEventListener('visibilitychange', reset, options);
    window.addEventListener('blur', reset, { signal: controller.signal });
    window.addEventListener('focus', reset, { signal: controller.signal });
    return () => controller.abort();
  }, []);
  const setPosition = () => {
    const el = log.current;
    if (!el || !chat.loaded) return;
    // 只有向上滚动才放弃底部跟随；图片撑高内容时 scrollTop 不变，不能据此判定离开底部。
    const distance = el.scrollHeight - el.scrollTop - el.clientHeight;
    const near_bottom = distance < 48;
    setAway(distance > Math.max(160, el.clientHeight / 3));
    following.current = near_bottom || (following.current && el.scrollTop >= last_top.current);
    last_top.current = el.scrollTop;
    if (following.current) setNewMessage(false);
    const first = Array.from(el.querySelectorAll<HTMLElement>('[data-chat-id]')).find(
      (node) => node.getBoundingClientRect().bottom > el.getBoundingClientRect().top,
    );
    if (!previous.current) return;
    if (first) {
      previous.current.anchor = first.dataset.chatId;
      previous.current.offset = first.getBoundingClientRect().top - el.getBoundingClientRect().top;
    }
    store.position(id, {
      top: el.scrollTop,
      following: following.current,
      anchor: previous.current.anchor,
      offset: previous.current.offset,
    });
    if (el.scrollTop < 24 && chat.cursor && !chat.error) void store.loadEarlier(id);
  };
  useLayoutEffect(() => {
    const viewport = log.current;
    const overlay = dock.current;
    const surface = composer.current;
    if (!viewport || !overlay || !surface) return;
    // 列表裁到输入框中线，末条消息仍须让出整个输入区（含上方提示）。
    const sync = () => {
      viewport.style.setProperty('--chat-dock-height', overlay.offsetHeight + 'px');
      viewport.style.setProperty('--chat-composer-height', surface.offsetHeight + 'px');
      if (previous.current && following.current) viewport.scrollTop = viewport.scrollHeight;
    };
    sync();
    const resize = new ResizeObserver(sync);
    resize.observe(overlay, { box: 'border-box' });
    resize.observe(surface, { box: 'border-box' });
    resize.observe(viewport.parentElement!, { box: 'border-box' });
    return () => resize.disconnect();
  }, []);
  const latest = chat.messages.at(-1)?.message_id;
  const first = chat.messages[0]?.message_id;
  useLayoutEffect(() => {
    const el = log.current;
    if (!el || !chat.loaded) return;
    const old = previous.current;
    if (!old) {
      const saved = store.positions[id];
      const target =
        saved?.anchor && el.querySelector<HTMLElement>('[data-chat-id="' + CSS.escape(saved.anchor) + '"]');
      // 恢复的阅读位置自带跟随意图，不能由滚动方向推断。
      following.current = saved?.following ?? true;
      if (saved?.following || !saved) el.scrollTop = el.scrollHeight;
      else if (target)
        el.scrollTop += target.getBoundingClientRect().top - el.getBoundingClientRect().top - (saved.offset ?? 0);
      else if (saved.anchor && chat.cursor && !chat.error && store.client) {
        void store.loadEarlier(id);
        return;
      } else el.scrollTop = saved.top;
    } else if (old.first !== first && old.anchor) {
      const anchor = el.querySelector<HTMLElement>('[data-chat-id="' + CSS.escape(old.anchor) + '"]');
      if (anchor)
        el.scrollTop += anchor.getBoundingClientRect().top - el.getBoundingClientRect().top - (old.offset ?? 0);
    } else if (following.current) el.scrollTop = el.scrollHeight;
    else if (old.last !== latest) setNewMessage(true);
    previous.current = { first, last: latest };
    setPosition();
  }, [first, latest, chat.loaded, chat.pending.length, chat.typing, chat.cursor, chat.error, store.client]);
  useEffect(() => {
    if (!highlight) return;
    const t = setTimeout(() => setHighlight(''), 1600);
    return () => clearTimeout(t);
  }, [highlight]);
  // 右侧栏的「定位到消息」：沿用引用跳转，逐页向前加载直到找到原消息。
  const jump_request = store.jump_request;
  useEffect(() => {
    if (!jump_request || jump_request.assistant_id !== id) return;
    store.clearJump(jump_request.revision);
    void jump(jump_request.message_id, true);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [jump_request?.revision]);
  async function jump(key: string, report_missing = false) {
    while (!chat.by_id.has(key) && chat.cursor && mounted.current) {
      const cursor = chat.cursor;
      await store.loadEarlier(id);
      if (cursor === chat.cursor) break;
    }
    if (!mounted.current) return;
    if (report_missing && !chat.by_id.has(key)) {
      runInAction(() => {
        store.notice = '原消息不可用';
      });
      return;
    }
    requestAnimationFrame(() => {
      const el = log.current;
      const target = el?.querySelector<HTMLElement>('[data-chat-id="' + CSS.escape(key) + '"]');
      if (!mounted.current || !el || !target) return;
      target.focus({ preventScroll: true });
      const viewport = el.getBoundingClientRect();
      const distance = target.getBoundingClientRect().top - viewport.top;
      const visible_height = (dock.current?.getBoundingClientRect().top ?? viewport.bottom) - viewport.top;
      el.scrollTop += distance - Math.max(0, (visible_height - target.offsetHeight) / 2);
      setPosition();
      setHighlight(key);
    });
  }
  function add(files: FileList | null, mode: 'file' | 'image' | 'paste' = 'file') {
    if (!files || !store.client) return;
    let offset = input.current?.selectionStart ?? chat.text.length;
    for (const file of files) {
      const kind = mode === 'paste' ? (file.type.startsWith('image/') ? 'image' : 'file') : mode;
      void store.upload(id, file, undefined, kind, offset);
      offset = 0;
    }
    input.current?.focus();
  }
  // 引用气泡进入视口时，再向前补读原消息。
  useEffect(() => {
    const element = log.current;
    if (!element || !chat.cursor || !store.client || chat.error || chat.older_loading) return;
    const observer = new IntersectionObserver(
      (entries) => {
        if (entries.some((entry) => entry.isIntersecting)) void store.loadEarlier(id);
      },
      { root: element },
    );
    for (const quote of element.querySelectorAll('[data-unloaded-quote="true"]')) observer.observe(quote);
    return () => observer.disconnect();
  }, [store, store.client, id, first, latest, chat.cursor, chat.error, chat.older_loading]);

  const online = !!store.client;
  const upload_incomplete = chat.files.some((f) => !f.result);
  const can_send = online && !upload_incomplete && (!!chat.text.trim() || !!chat.files.length);
  const last_owner = chat.messages.filter((m) => m.sender === 'owner').at(-1)?.message_id;
  return (
    <div
      className={styles.chat}
      data-dragging={drag}
      onDragOver={(e) => {
        if (e.dataTransfer.types.includes('Files')) {
          e.preventDefault();
          setDrag(true);
        }
      }}
      onDragLeave={(e) => {
        if (!(e.relatedTarget instanceof Node && e.currentTarget.contains(e.relatedTarget))) setDrag(false);
      }}
      onDrop={(e) => {
        e.preventDefault();
        setDrag(false);
        add(e.dataTransfer.files);
      }}
    >
      <ConfirmationsBar assistant_id={id} />
      <div className={styles.log} role="log" aria-label="私聊记录" ref={log} onScroll={setPosition}
        onLoad={(event) => {
          // 预览晚于消息到达，图片撑开后沿用当前的底部跟随意图。
          if (following.current && event.target instanceof HTMLImageElement && event.target.closest(`.${styles.image_open}`)) {
            event.currentTarget.scrollTop = event.currentTarget.scrollHeight;
          }
        }}>
        {chat.error && (
          <p role="alert">
            {chat.error} <button onClick={() => void store.refresh(id)}>重试</button>
          </p>
        )}
        {!chat.loaded ? (
          <p className={styles.meta}>正在读取聊天…</p>
        ) : !chat.messages.length && !chat.pending.length ? (
          <p className={styles.meta}>向{item.name}交代第一件事吧</p>
        ) : (
          <p className={styles.meta}>
            {chat.older_loading ? (
              '正在读取更早消息…'
            ) : !chat.cursor ? (
              '没有更早的消息'
            ) : (
              <button onClick={() => void store.loadEarlier(id)}>更早的消息</button>
            )}
          </p>
        )}
        {chat.messages.map((m, i) => {
          const prev = chat.messages[i - 1];
          const copied = m.parts.some(p => p.type === 'text') ? chatExcerpt(m, '\n') : '';
          const owner = m.sender === 'owner';
          const owner_note = [
            owner && m.channel && '来自' + platformName[m.channel],
            last_owner === m.message_id && !chat.pending.length && (m.owner_status === 'failed' ? '处理失败' : '已送达'),
          ].filter(Boolean).join(' · ');
          const parts = mergeTextParts(m.parts);
          const content = parts.map((part, index) => part.type === 'text'
            ? <div key={index} className={styles.bubble}><ChatText text={part.text} markdown={!owner} /></div>
            : <ChatFile key={part.file.file_id} id={id} file={part.file} inline={part.type === 'image'} />);
          const first = parts[0];
          const quote_with_text = !!m.reply_to_message_id && first?.type === 'text';
          const divider = !prev || m.created_at_ms - prev.created_at_ms > 300000;
          const quoted = m.reply_to_message_id ? chat.by_id.get(m.reply_to_message_id) : undefined;
          return (
            <Fragment key={m.message_id}>
              {divider && (
                <time className={styles.meta}>
                  {new Date(m.created_at_ms).toLocaleString('zh-CN', {
                    month: 'numeric',
                    day: 'numeric',
                    hour: '2-digit',
                    minute: '2-digit',
                  })}
                </time>
              )}
              <article
                className={styles.message}
                tabIndex={-1}
                data-owner={owner}
                data-chat-id={m.message_id}
                data-highlight={highlight === m.message_id}
              >
                <span className={styles.face}>
                  {(divider || prev?.sender !== m.sender) &&
                    (owner ? (
                      <span className={styles.avatar}>
                        <Icon name="user" size={17} />
                      </span>
                    ) : (
                      <Avatar item={item} />
                    ))}
                </span>
                <div className={styles.message_body}>
                  <div className={styles.bubble_row}>
                    {m.reply_to_message_id ? <div className={styles.bubble}>
                      <button
                          className={styles.quote}
                          data-unloaded-quote={!quoted && !!chat.cursor}
                          disabled={!quoted && chat.cursor === null}
                          onClick={() => void jump(m.reply_to_message_id!)}
                        >
                          {quoted
                            ? (quoted.sender === 'owner' ? '我' : item.name) + '：' + chatExcerpt(quoted)
                            : chat.cursor
                              ? '查看引用的原消息'
                              : '原消息不可用'}
                      </button>
                      {quote_with_text && <ChatText text={first.text} markdown={!owner} />}
                    </div> : content[0]}
                    <div className={styles.actions} role="group" aria-label="消息操作">
                      <Button
                        size="small"
                        variant="text"
                        iconOnly
                        aria-label="复制"
                        title="复制"
                        disabled={!copied}
                        onClick={() => {
                          setCopyError('');
                          void copyText(copied).catch(() => setCopyError('复制失败，请选择正文复制。'));
                        }}
                      >
                        <Icon name="copy" size={15} />
                      </Button>
                      <Button
                        size="small"
                        variant="text"
                        iconOnly
                        aria-label="引用"
                        title="引用"
                        onClick={() => {
                          runInAction(() => {
                            chat.quote = m;
                          });
                          input.current?.focus();
                        }}
                      >
                        <Icon name="quote" size={15} />
                      </Button>
                    </div>
                  </div>
                  {content.slice(m.reply_to_message_id && !quote_with_text ? 0 : 1)}
                  {!owner && m.channel && <DeliveryNote message={m} />}
                  {owner_note && <small>{owner_note}</small>}
                </div>
              </article>
              {m.owner_status === 'failed' && (
                <p className={styles.meta}>
                  {item.name}暂时无法处理这条来信 · <button onClick={change_model}>更换模型</button>
                </p>
              )}
            </Fragment>
          );
        })}
        {chat.pending.map((p) => (
          <article key={p.request.idempotency_key} className={styles.message} data-owner="true">
            <span className={styles.avatar}>
              <Icon name="user" size={17} />
            </span>
            <div className={styles.message_body}>
              {p.request.parts.map((part, index) => {
                if (part.type === 'text') return <div key={index} className={styles.bubble}><div className={styles.plain}>{part.text}</div></div>;
                const file = p.files.find(f => f.file_id === part.file_id);
                return file && <ChatFile key={file.file_id} id={id} file={file} inline={part.type === 'image'} pending />;
              })}
              <small>
                {p.error ? (
                  <>
                    发送失败 ·{' '}
                    <button disabled={!online} onClick={() => void store.retry(id, p)}>
                      重试
                    </button>
                  </>
                ) : (
                  '发送中'
                )}
              </small>
            </div>
          </article>
        ))}
        {chat.typing && (
          <div className={styles.typing}>
            <Avatar item={item} />
            正在输入…
          </div>
        )}
      </div>
      <div className={styles.composer_dock} ref={dock}>
        {new_message ? (
          <button
            className={styles.jump}
            onClick={() => {
              if (log.current) log.current.scrollTop = log.current.scrollHeight;
            }}
          >
            新消息 ↓
          </button>
        ) : (
          away && (
            <Tooltip content="返回最新">
              <button
                type="button"
                aria-label="返回最新"
                className={styles.scroll_bottom}
                onClick={() => {
                  if (log.current) log.current.scrollTop = log.current.scrollHeight;
                }}
              >
                <Icon name="arrow-down" size={16} />
              </button>
            </Tooltip>
          )
        )}
        {copy_error && <p role="alert" className={styles.copy_error}>{copy_error}</p>}
        <div className={`${styles.compose} ${composerStyles.surface}`} ref={composer}>
          <div className={styles.draft_context}>
            {chat.quote && (
              <div className={styles.draft_quote}>
                <span>回复：{chatExcerpt(chat.quote)}</span>
                <button
                  aria-label="取消引用"
                  onClick={() =>
                    runInAction(() => {
                      chat.quote = null;
                    })
                  }
                >
                  ×
                </button>
              </div>
            )}
            {chat.files.length > 0 && (
              <div aria-label="待发送附件" className={composerStyles.attachment_list}>
                {chat.files.map((draft) => (
                  <Fragment key={draft.key}>
                    {draft.before.length > 0 && <textarea className={composerStyles.textarea} rows={1}
                      aria-label={'位于 ' + draft.file.name + ' 前的文字'} value={draft.before}
                      onChange={(e) => runInAction(() => {
                        chat.files = chat.files.map(f => f.key === draft.key ? { ...f, before: e.target.value } : f);
                      })} />}
                    <AssistantDraftAttachment draft={draft} online={online}
                      on_retry={() => void store.upload(id, draft.file, draft.key)}
                      on_remove={() => store.removeFile(id, draft.key)} />
                  </Fragment>
                ))}
              </div>
            )}
          </div>
          <input
            hidden
            type="file"
            multiple
            ref={file_input}
            onChange={(e) => {
              add(e.target.files);
              e.target.value = '';
            }}
          />
          <input hidden type="file" multiple ref={image_input} accept="image/png,image/jpeg,image/webp,image/gif"
            onChange={(e) => { add(e.target.files, 'image'); e.target.value = ''; }} />
          <ComposerTextarea
            ref={input}
            aria-label="输入消息"
            placeholder="输入消息…"
            disabled={!online}
            value={chat.text}
            onChange={(e) =>
              runInAction(() => {
                chat.text = e.target.value;
              })
            }
            onPaste={(e) => {
              if (e.clipboardData.files.length) {
                e.preventDefault();
                add(e.clipboardData.files, 'paste');
              }
            }}
            onCompositionStart={input_method.onCompositionStart}
            onCompositionEnd={input_method.onCompositionEnd}
            onKeyUp={input_method.onKeyUp}
            onKeyDown={(e) => {
              if (e.key === 'Enter' && !e.shiftKey && !input_method.shouldIgnoreKeyDown(e)) {
                e.preventDefault();
                if (can_send) store.send(id);
              }
            }}
          />
          <footer className={composerStyles.actions}>
            <ComposerAttachmentButton disabled={!online} onClick={() => file_input.current?.click()} />
            <Button aria-label="发送图片" title="发送图片" variant="text" iconOnly
              className={composerStyles.round_button} disabled={!online} onClick={() => image_input.current?.click()}>
              <Icon name="image" size={17} />
            </Button>
            <span className={styles.spacer} />
            <ComposerPrimaryButton
              aria-label="发送"
              title={upload_incomplete ? '文件上传完成后才能发送' : '发送'}
              disabled={!can_send}
              onClick={() => store.send(id)}
            />
          </footer>
        </div>
      </div>
    </div>
  );
});

/**
 * 私聊正文。助理回复按 Markdown 渲染（模型难免直接输出 Markdown）；主人自己输入的
 * 文字保持原样，避免把星号、井号等字符当成格式。私聊不解析本地文件引用。
 */
function ChatText({ text, markdown }: { text: string; markdown: boolean }) {
  const theme = useAppearance().preset;
  if (!markdown) return <div className={styles.plain}>{text}</div>;
  return <div className={styles.rich}><MarkdownContent theme={theme} text={text} /></div>;
}

/**
 * 一次发布中相邻的多段文字合成一个气泡，段间空一行：它们属于同一条消息，
 * 共用复制与引用，不应看起来像另一条消息。图片和文件仍按原顺序单独展示。
 */
function mergeTextParts(parts: readonly AssistantChatPart[]): AssistantChatPart[] {
  const merged: AssistantChatPart[] = [];
  for (const part of parts) {
    const last = merged.at(-1);
    if (part.type === 'text' && last?.type === 'text') merged[merged.length - 1] = { ...last, text: last.text + '\n\n' + part.text };
    else merged.push(part);
  }
  return merged;
}
