import { observer } from "mobx-react-lite";
import { useEffect, useMemo, useState } from "react";
import type { PinnedMemorySnapshot } from "@ez-assistant/protocol";
import { Icon } from "../../../components/Icon";
import { PresenceBoundary } from "../../../components/Presence";
import type { MemorySettingsStore } from "../../../stores/MemorySettingsStore";
import { SessionActionDialog } from "../../sessions/SessionActionDialog";
import styles from "./index.module.scss";

type MemoryDraft = Readonly<{
  memory: PinnedMemorySnapshot | null;
  category: string;
  content: string;
}>;

export type PinnedMemoryListProps = Readonly<{
  store: MemorySettingsStore;
  /** 列表标题；页面已有分区标题时省略，只显示数量。 */
  heading?: string;
  /** 标题旁的简短说明，例如谁能看到这些记忆。 */
  description?: string;
  /** 新增或编辑草稿打开时通知所在页面。 */
  on_editing_change?: (editing: boolean) => void;
}>;

/** 一个范围内的记忆：搜索、新增、编辑和删除，每次操作立即生效。 */
export const PinnedMemoryList = observer(function PinnedMemoryList(props: PinnedMemoryListProps) {
  const { store, on_editing_change } = props;
  const [draft, setDraft] = useState<MemoryDraft | null>(null);
  const [deleting, setDeleting] = useState<PinnedMemorySnapshot | null>(null);
  const [query, setQuery] = useState("");
  const collection = store.collection;
  const pending = store.pending_action?.startsWith("pinned:") ?? false;

  useEffect(() => {
    if (!on_editing_change) return;
    on_editing_change(draft !== null);
    return () => on_editing_change(false);
  }, [draft, on_editing_change]);

  const memories = useMemo(() => {
    const normalized = query.trim().toLocaleLowerCase();
    const items = collection?.items ?? [];
    if (!normalized) return items;
    return items.filter((memory) => (
      memory.category.toLocaleLowerCase().includes(normalized)
      || memory.content.toLocaleLowerCase().includes(normalized)
    ));
  }, [collection, query]);

  async function save() {
    if (!draft) return;
    const category = draft.category.trim();
    const content = draft.content.trim();
    if (!category || !content) {
      store.showError("请填写分类和正文。");
      return;
    }
    const saved = draft.memory
      ? await store.updatePinnedMemory(draft.memory, category, content)
      : await store.createPinnedMemory(category, content);
    if (saved) setDraft(null);
  }

  async function confirmDelete() {
    if (!deleting) return;
    if (await store.deletePinnedMemory(deleting)) setDeleting(null);
  }

  return (
    <>
      <div className={styles.header}>
        <div className={styles.title}>
          <div>
            {props.heading && <h4>{props.heading}</h4>}
            <span>{collection?.items.length ?? 0} / {collection?.capabilities.max_pinned_entries ?? 0}</span>
          </div>
          {props.description && <p>{props.description}</p>}
        </div>
        <div>
          <label className={styles.search}>
            <Icon name="search" size={14} />
            <input aria-label="搜索记忆" onChange={(event) => setQuery(event.currentTarget.value)} placeholder="搜索分类或正文" value={query} />
          </label>
          {!draft && (
            <button disabled={!collection} onClick={() => setDraft({ memory: null, category: "", content: "" })} type="button">
              <Icon name="plus" size={14} />添加
            </button>
          )}
        </div>
      </div>

      {draft && (
        <MemoryEditor draft={draft} on_cancel={() => setDraft(null)} on_change={setDraft} on_save={() => void save()} pending={pending} />
      )}

      {!draft && (
        <div className={styles.rows}>
          {memories.map((memory) => (
            <article key={memory.id}>
              <div className={styles.row_body}>
                <div>
                  <strong>{memory.category}</strong>
                  <small>{createdByLabel(memory)} · {formatTime(memory.updated_at_ms)}</small>
                </div>
                <p>{memory.content}</p>
              </div>
              <div className={styles.row_actions}>
                <button aria-label="编辑记忆" onClick={() => setDraft({ memory, category: memory.category, content: memory.content })} type="button">
                  <Icon name="edit" size={14} />
                </button>
                <button aria-label="删除记忆" onClick={() => setDeleting(memory)} type="button">
                  <Icon name="trash" size={14} />
                </button>
              </div>
            </article>
          ))}
          {memories.length === 0 && (
            <p className={styles.empty}>{query ? "没有匹配的记忆。" : "还没有记忆。"}</p>
          )}
        </div>
      )}

      {store.conflict_message && <p className={styles.conflict}>{store.conflict_message}</p>}
      {store.error_message && <p className={styles.error}>{store.error_message}</p>}
      {store.notice_message && <p className={styles.notice}>{store.notice_message}</p>}
      <PresenceBoundary present={deleting !== null}>
        {deleting && (
          <SessionActionDialog
            confirm_label="删除记忆"
            is_danger
            is_pending={pending}
            on_cancel={() => setDeleting(null)}
            on_confirm={() => void confirmDelete()}
            title={`删除“${deleting.category}”中的这条记忆？`}
          >
            <p>删除后，之后的聊天不再使用这条记忆。</p>
          </SessionActionDialog>
        )}
      </PresenceBoundary>
    </>
  );
});

function MemoryEditor(props: Readonly<{
  draft: MemoryDraft;
  on_cancel: () => void;
  on_change: (draft: MemoryDraft) => void;
  on_save: () => void;
  pending: boolean;
}>) {
  return (
    <div className={styles.editor}>
      <strong>{props.draft.memory ? "编辑记忆" : "添加记忆"}</strong>
      <label>
        分类
        <input
          onChange={(event) => props.on_change({ ...props.draft, category: event.currentTarget.value })}
          placeholder="例如：工作偏好、常用约定"
          value={props.draft.category}
        />
      </label>
      <label>
        正文
        <textarea
          onChange={(event) => props.on_change({ ...props.draft, content: event.currentTarget.value })}
          placeholder="记录需要长期保留的稳定信息"
          value={props.draft.content}
        />
      </label>
      <div>
        <button onClick={props.on_cancel} type="button">取消</button>
        <button className={styles.primary} disabled={props.pending} onClick={props.on_save} type="button">保存</button>
      </div>
    </div>
  );
}

function createdByLabel(memory: PinnedMemorySnapshot): string {
  return memory.created_by.type === "user" ? "用户添加" : "智能体添加";
}

function formatTime(timestamp_ms: number): string {
  return new Intl.DateTimeFormat("zh-CN", {
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    hour12: false,
  }).format(new Date(timestamp_ms));
}
