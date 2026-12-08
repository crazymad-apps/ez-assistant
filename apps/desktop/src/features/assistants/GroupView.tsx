import { Fragment, useEffect, useLayoutEffect, useRef, useState } from 'react';
import { runInAction } from 'mobx';
import { observer } from 'mobx-react-lite';
import type { AssistantGroupMessage, AssistantGroupSnapshot } from '@ez-assistant/protocol';
import { Button } from '../../components/Button';
import { ConnectionNotice } from '../../components/ConnectionNotice';
import { Icon } from '../../components/Icon';
import { useInputMethodGuard } from '../../components/InputMethodGuard';
import { ComposerAttachmentButton, ComposerPrimaryButton, ComposerTextarea, composerStyles } from '../../components/MessageComposer';
import { SelectionPopover } from '../../components/SelectionPopover';
import { copyText } from '../../platform/clipboard';
import { useRootStore } from '../../stores/RootStoreContext';
import { SessionNavigation } from '../sessions/SessionNavigation';
import { Avatar } from './AssistantList';
import { AssistantDraftAttachment } from './AssistantDraftAttachment';
import { chatExcerpt, groupFilesPath } from './AssistantStore';
import { ChatFile } from './ChatFile';
import { ChatText, mergeTextParts } from './ChatText';
import { useSpeakerName } from './GroupList';
import { useMessageActionHover } from './useMessageActionHover';
import styles from './assistant.module.scss';

/** 内置群的中栏：标题、群聊天与输入框。群不存在（已解散）时提示并回到助理。 */
export const GroupView = observer(function GroupView() {
  const root = useRootStore();
  const store = root.assistants;
  const group = store.active_group;
  const online = root.local_connection.state === 'connected';
  return (
    <section className={styles.view} aria-label="群聊">
      <header className={styles.header} data-tauri-drag-region="deep">
        {!root.navigation.effective_left_sidebar_open && (
          <SessionNavigation assistant_mode sidebar_open={false} on_toggle={() => root.toggleLeftSidebar()} />
        )}
        <h1 title={group?.name}>{group?.name ?? '群聊'}</h1>
        {group && <small>{group.members.length} 位助理</small>}
        <div className={styles.spacer} />
        {group && (
          <Button
            aria-label={store.panel_open ? '收起群信息' : '展开群信息'}
            title={store.panel_open ? '收起群信息' : '展开群信息'}
            aria-pressed={store.panel_open}
            variant="text"
            iconOnly
            data-assistant-panel-toggle
            onClick={() => store.setPanelOpen(!store.panel_open)}
          >
            <Icon name="sidebar-right" size={16} />
          </Button>
        )}
      </header>
      {!online && (
        <ConnectionNotice>
          Runtime 连接不可用，当前内容为上次快照。<button onClick={() => root.retryLocalConnection()}>重新连接</button>
        </ConnectionNotice>
      )}
      {group ? (
        <GroupChatView key={group.group_id} group={group} />
      ) : store.groups.loaded ? (
        <div className={styles.empty}>
          <h2>该群已解散</h2>
          <Button onClick={store.closeGroup}>返回助理</Button>
        </div>
      ) : (
        <div className={styles.empty} role="status">正在读取群聊…</div>
      )}
    </section>
  );
});

const GroupChatView = observer(function GroupChatView({ group }: { group: AssistantGroupSnapshot }) {
  const { assistants: store } = useRootStore();
  const groups = store.groups;
  const id = group.group_id;
  const chat = groups.chat(id);
  const speaker = useSpeakerName();
  const files_path = groupFilesPath(id);
  const log = useRef<HTMLDivElement>(null);
  const dock = useRef<HTMLDivElement>(null);
  const composer = useRef<HTMLDivElement>(null);
  const input = useRef<HTMLTextAreaElement>(null);
  const image_input = useRef<HTMLInputElement>(null);
  const file_input = useRef<HTMLInputElement>(null);
  const input_method = useInputMethodGuard();
  // 底部跟随：在底部附近时新消息自动滚到底；向前加载时按首条可见消息保持位置。
  const following = useRef(true);
  const anchor = useRef<{ id: string; offset: number } | null>(null);
  const [mention_open, setMentionOpen] = useState(false);
  const [copy_error, setCopyError] = useState('');
  const [drag, setDrag] = useState(false);
  useEffect(() => {
    void groups.refresh(id);
  }, [groups, id]);
  useMessageActionHover(log);
  const first = chat.messages[0]?.message_id;
  const latest = chat.messages.at(-1)?.message_id;
  const member_names = (ids: readonly string[]) =>
    ids.map((member) => store.items.find((item) => item.assistant_id === member)?.name ?? '已删除的助理');
  const typing = member_names(group.members.filter((member) => groups.typing[member]));
  useLayoutEffect(() => {
    const viewport = log.current;
    const overlay = dock.current;
    const surface = composer.current;
    if (!viewport || !overlay || !surface) return;
    // 与私聊相同：输入框浮在消息之上，消息列表按输入区实际高度留出底部空间。
    const sync = () => {
      viewport.style.setProperty('--chat-dock-height', overlay.offsetHeight + 'px');
      viewport.style.setProperty('--chat-composer-height', surface.offsetHeight + 'px');
      if (following.current) viewport.scrollTop = viewport.scrollHeight;
    };
    sync();
    const resize = new ResizeObserver(sync);
    resize.observe(overlay, { box: 'border-box' });
    resize.observe(surface, { box: 'border-box' });
    resize.observe(viewport.parentElement!, { box: 'border-box' });
    return () => resize.disconnect();
  }, []);
  useLayoutEffect(() => {
    const el = log.current;
    if (!el) return;
    const saved = anchor.current;
    const target = saved && el.querySelector<HTMLElement>('[data-chat-id="' + CSS.escape(saved.id) + '"]');
    if (saved && target) {
      el.scrollTop += target.getBoundingClientRect().top - el.getBoundingClientRect().top - saved.offset;
      anchor.current = null;
    } else if (following.current) el.scrollTop = el.scrollHeight;
  }, [first, latest, chat.loaded, chat.pending.length, typing.length]);
  function onScroll() {
    const el = log.current;
    if (!el || !chat.loaded) return;
    following.current = el.scrollHeight - el.scrollTop - el.clientHeight < 48;
    if (el.scrollTop < 24 && chat.cursor && !chat.error && !chat.older_loading) {
      const node = el.querySelector<HTMLElement>('[data-chat-id]');
      if (node) anchor.current = { id: node.dataset.chatId!, offset: node.getBoundingClientRect().top - el.getBoundingClientRect().top };
      void groups.loadEarlier(id);
    }
  }
  function add(files: FileList | null, mode: 'file' | 'image' | 'paste' = 'file') {
    if (!files || !store.client) return;
    let offset = input.current?.selectionStart ?? chat.text.length;
    for (const file of files) {
      const kind = mode === 'paste' ? (file.type.startsWith('image/') ? 'image' : 'file') : mode;
      void groups.upload(id, file, undefined, kind, offset);
      offset = 0;
    }
    input.current?.focus();
  }
  const mentions = groups.mentions[id] ?? [];
  const mention_options = group.members
    .filter((member) => !mentions.includes(member))
    .map((member) => ({ value: member, label: member_names([member])[0] }));
  function mention(member: string) {
    groups.setMentions(id, [...mentions, member]);
    setMentionOpen(false);
    input.current?.focus();
  }
  const online = !!store.client;
  const upload_incomplete = chat.files.some((f) => !f.result);
  const can_send = online && !upload_incomplete && (!!chat.text.trim() || !!chat.files.length);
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
      <div className={styles.log} role="log" aria-label="群聊记录" ref={log} onScroll={onScroll}>
        {chat.error && (
          <p role="alert">
            {chat.error} <button onClick={() => void groups.refresh(id)}>重试</button>
          </p>
        )}
        {!chat.loaded ? (
          <p className={styles.meta}>正在读取聊天…</p>
        ) : !chat.messages.length && !chat.pending.length ? (
          <p className={styles.meta}>在群里说句话，群里的助理都会回复</p>
        ) : (
          <p className={styles.meta}>
            {chat.older_loading ? '正在读取更早消息…' : !chat.cursor ? '没有更早的消息'
              : <button onClick={() => void groups.loadEarlier(id)}>更早的消息</button>}
          </p>
        )}
        {chat.messages.map((m, i) => (
          <GroupMessage
            key={m.message_id}
            message={m}
            previous={chat.messages[i - 1]}
            quoted={m.reply_to_message_id ? chat.by_id.get(m.reply_to_message_id) : undefined}
            files_path={files_path}
            speaker={speaker(m)}
            quoted_speaker={(message) => speaker(message)}
            mention_names={member_names(m.mentions ?? [])}
            on_quote={() => {
              runInAction(() => { chat.quote = m; });
              input.current?.focus();
            }}
            on_copy_error={setCopyError}
          />
        ))}
        {chat.pending.map((p) => (
          <article key={p.request.idempotency_key} className={styles.message} data-owner="true">
            <span className={styles.avatar}><Icon name="user" size={17} /></span>
            <div className={styles.message_body}>
              {!!p.request.mentions?.length && (
                <small className={styles.mention_line}>@{member_names(p.request.mentions).join(' @')}</small>
              )}
              {p.request.parts.map((part, index) => {
                if (part.type === 'text') return <div key={index} className={styles.bubble}><div className={styles.plain}>{part.text}</div></div>;
                const file = p.files.find((f) => f.file_id === part.file_id);
                return file && <ChatFile key={file.file_id} files_path={files_path} file={file} inline={part.type === 'image'} pending />;
              })}
              <small>
                {p.error ? (
                  <>发送失败 · <button disabled={!online} onClick={() => void groups.retry(id, p)}>重试</button></>
                ) : '发送中'}
              </small>
            </div>
          </article>
        ))}
        {typing.length > 0 && <div className={styles.typing}>{typing.join('、')} 正在处理…</div>}
      </div>
      <div className={styles.composer_dock} ref={dock}>
        {copy_error && <p role="alert" className={styles.copy_error}>{copy_error}</p>}
        <div className={`${styles.compose} ${composerStyles.surface}`} ref={composer}>
          <div className={styles.draft_context}>
            {chat.quote && (
              <div className={styles.draft_quote}>
                <span>回复：{chatExcerpt(chat.quote)}</span>
                <button aria-label="取消引用" onClick={() => runInAction(() => { chat.quote = null; })}>×</button>
              </div>
            )}
            {mentions.length > 0 && (
              <div className={styles.mention_chips} aria-label="已 @ 的助理">
                {mentions.map((member) => (
                  <span key={member}>
                    @{member_names([member])[0]}
                    <button aria-label={'取消 @' + member_names([member])[0]}
                      onClick={() => groups.setMentions(id, mentions.filter((m) => m !== member))}>×</button>
                  </span>
                ))}
              </div>
            )}
            {chat.files.length > 0 && (
              <div aria-label="待发送附件" className={composerStyles.attachment_list}>
                {chat.files.map((draft) => (
                  <Fragment key={draft.key}>
                    {draft.before.length > 0 && <textarea className={composerStyles.textarea} rows={1}
                      aria-label={'位于 ' + draft.file.name + ' 前的文字'} value={draft.before}
                      onChange={(e) => runInAction(() => {
                        chat.files = chat.files.map((f) => (f.key === draft.key ? { ...f, before: e.target.value } : f));
                      })} />}
                    <AssistantDraftAttachment draft={draft} online={online}
                      on_retry={() => void groups.upload(id, draft.file, draft.key)}
                      on_remove={() => groups.removeFile(id, draft.key)} />
                  </Fragment>
                ))}
              </div>
            )}
          </div>
          <input hidden type="file" multiple ref={file_input}
            onChange={(e) => { add(e.target.files); e.target.value = ''; }} />
          <input hidden type="file" multiple ref={image_input} accept="image/png,image/jpeg,image/webp,image/gif"
            onChange={(e) => { add(e.target.files, 'image'); e.target.value = ''; }} />
          <ComposerTextarea
            ref={input}
            aria-label="输入消息"
            placeholder={mentions.length ? '输入消息…' : '输入消息…（不 @ 时群里所有助理都会回复）'}
            disabled={!online}
            value={chat.text}
            onChange={(e) => {
              const value = e.target.value;
              const caret = e.target.selectionStart ?? value.length;
              const typed = value.length === chat.text.length + 1 ? value[caret - 1] : '';
              // 刚输入的 @ 不留在正文里，改为打开成员选择；选中的成员随消息一起发送。
              if ((typed === '@' || typed === '＠') && mention_options.length) {
                runInAction(() => { chat.text = value.slice(0, caret - 1) + value.slice(caret); });
                setMentionOpen(true);
                return;
              }
              runInAction(() => { chat.text = value; });
            }}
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
                if (can_send) groups.send(id);
              }
            }}
          />
          <footer className={composerStyles.actions}>
            <ComposerAttachmentButton disabled={!online} onClick={() => file_input.current?.click()} />
            <Button aria-label="发送图片" title="发送图片" variant="text" iconOnly
              className={composerStyles.round_button} disabled={!online} onClick={() => image_input.current?.click()}>
              <Icon name="image" size={17} />
            </Button>
            <SelectionPopover
              aria_label="@ 助理"
              title="@ 助理"
              open={mention_open}
              on_open_change={setMentionOpen}
              on_select={mention}
              options={mention_options}
              selected=""
              disabled={!online || !mention_options.length}
              trigger_variant="icon"
              trigger_class_name={composerStyles.round_button}
              trigger_content={<Icon name="at" size={17} />}
            />
            <span className={styles.spacer} />
            <ComposerPrimaryButton
              aria-label="发送"
              title={upload_incomplete ? '文件上传完成后才能发送' : '发送'}
              disabled={!can_send}
              onClick={() => groups.send(id)}
            />
          </footer>
        </div>
      </div>
    </div>
  );
});

/** 群里的一条消息：发言人头像与名称、@ 的成员、引用与正文；主人的消息在右侧。 */
const GroupMessage = observer(function GroupMessage(props: {
  message: AssistantGroupMessage;
  previous: AssistantGroupMessage | undefined;
  quoted: AssistantGroupMessage | undefined;
  files_path: string;
  speaker: string;
  quoted_speaker(message: AssistantGroupMessage): string;
  mention_names: string[];
  on_quote(): void;
  on_copy_error(error: string): void;
}) {
  const { assistants } = useRootStore();
  const m = props.message;
  const owner = m.sender.type === 'owner';
  const assistant = m.sender.type === 'assistant'
    ? assistants.items.find((item) => m.sender.type === 'assistant' && item.assistant_id === m.sender.assistant_id)
    : undefined;
  const prev = props.previous;
  const divider = !prev || m.created_at_ms - prev.created_at_ms > 300000;
  const same_speaker = !divider && prev && JSON.stringify(prev.sender) === JSON.stringify(m.sender);
  const parts = mergeTextParts(m.parts);
  const content = parts.map((part, index) => part.type === 'text'
    ? <div key={index} className={styles.bubble}><ChatText text={part.text} markdown={!owner} /></div>
    : <ChatFile key={part.file.file_id} files_path={props.files_path} file={part.file} inline={part.type === 'image'} />);
  const first = parts[0];
  const quote_with_text = !!m.reply_to_message_id && first?.type === 'text';
  const copied = m.parts.some((p) => p.type === 'text') ? chatExcerpt(m, '\n') : '';
  let face = null;
  if (!same_speaker) {
    if (owner) face = <span className={styles.avatar}><Icon name="user" size={17} /></span>;
    else if (assistant) face = <Avatar item={assistant} />;
    else face = <span className={styles.avatar}><Icon name="bot" size={17} /></span>;
  }
  let status = '';
  if (owner && m.owner_status === 'failed') status = '有助理暂时无法处理这条消息';
  return (
    <>
      {divider && (
        <time className={styles.meta}>
          {new Date(m.created_at_ms).toLocaleString('zh-CN', { month: 'numeric', day: 'numeric', hour: '2-digit', minute: '2-digit' })}
        </time>
      )}
      <article className={styles.message} tabIndex={-1} data-owner={owner} data-chat-id={m.message_id}>
        <span className={styles.face}>{face}</span>
        <div className={styles.message_body}>
          {!owner && !same_speaker && <small className={styles.speaker}>{props.speaker}</small>}
          {props.mention_names.length > 0 && (
            <small className={styles.mention_line}>@{props.mention_names.join(' @')}</small>
          )}
          <div className={styles.bubble_row}>
            {/* 与私聊相同：引用和紧随的第一段文字同在一个气泡里，不单独成泡。 */}
            {m.reply_to_message_id ? (
              <div className={styles.bubble}>
                <span className={styles.quote}>
                  {props.quoted ? props.quoted_speaker(props.quoted) + '：' + chatExcerpt(props.quoted) : '引用的消息'}
                </span>
                {quote_with_text && <ChatText text={first.text} markdown={!owner} />}
              </div>
            ) : content[0]}
            <div className={styles.actions} role="group" aria-label="消息操作">
              <Button size="small" variant="text" iconOnly aria-label="复制" title="复制" disabled={!copied}
                onClick={() => {
                  props.on_copy_error('');
                  void copyText(copied).catch(() => props.on_copy_error('复制失败，请选择正文复制。'));
                }}>
                <Icon name="copy" size={15} />
              </Button>
              <Button size="small" variant="text" iconOnly aria-label="引用" title="引用" onClick={props.on_quote}>
                <Icon name="quote" size={15} />
              </Button>
            </div>
          </div>
          {content.slice(m.reply_to_message_id && !quote_with_text ? 0 : 1)}
          {status && <small>{status}</small>}
        </div>
      </article>
    </>
  );
});
