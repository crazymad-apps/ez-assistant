import { observer } from "mobx-react-lite";
import { useEffect, useMemo, useState, type KeyboardEvent } from "react";
import type {
  AttachmentSummary,
  SessionArtifact,
  SessionId,
  SessionResourceEntry,
  SessionResourceLocator,
} from "@ez-assistant/protocol";
import {
  DropdownMenu,
  DropdownMenuContent,
  DropdownMenuItem,
  DropdownMenuTrigger,
} from "../../../components/DropdownMenu";
import { Icon, type IconName } from "../../../components/Icon";
import { useRootStore } from "../../../stores/RootStoreContext";
import { ResourceMaterialIcon } from "../ResourceMaterialIcon";
import type { SessionResourceRootItem } from "../SessionResourceTree";
import styles from "./index.module.scss";

type SuggestedFile = Readonly<{
  id: string;
  name: string;
  subtitle: string;
  search_text: string;
  on_open: () => void;
}>;

export const ResourceNewTab = observer(function ResourceNewTab(props: Readonly<{
  tab_key: string;
  scope_key: string;
  session_id: SessionId | null;
  roots: readonly SessionResourceRootItem[];
  workspace_available: boolean;
  terminal_available: boolean;
  browser_available: boolean;
  desktop_available: boolean;
  app_available: boolean;
  on_open_side_chat: () => void;
  on_open_context: () => void;
  on_open_terminal: () => void;
  on_open_files: () => void;
  on_open_app: () => void;
  on_open_browser: (url?: string) => void;
  on_open_desktop: () => void;
  on_open_session_file: (locator: SessionResourceLocator, name: string) => void;
  on_open_host_file: (path: string) => void;
  on_open_attachment: (attachment: AttachmentSummary, siblings: readonly AttachmentSummary[]) => void;
}>) {
  const root_store = useRootStore();
  const files = root_store.reading_files;
  const client = root_store.reading_resources.client;
  const history = props.session_id
    ? root_store.reading_projection.conversation_histories.get(props.session_id)
    : undefined;
  const [query, setQuery] = useState("");
  const [session_artifacts, setSessionArtifacts] = useState<readonly SessionArtifact[]>([]);
  const [workspace_entries, setWorkspaceEntries] = useState<readonly (Readonly<{
    name: string;
    locator?: SessionResourceLocator;
    host_path?: string;
  }>)[]>([]);

  useEffect(() => {
    if (!props.session_id || !client) {
      setSessionArtifacts([]);
      return;
    }
    const controller = new AbortController();
    void client
      .command(
        { type: "list_artifacts", payload: { session_id: props.session_id, page: { limit: 20 } } },
        { signal: controller.signal },
      )
      .then((result) => {
        if (!controller.signal.aborted) setSessionArtifacts(result.payload.artifacts ?? []);
      })
      .catch(() => {
        if (!controller.signal.aborted) setSessionArtifacts([]);
      });
    return () => controller.abort();
  }, [client, props.session_id]);

  const primary_root = useMemo(
    () => props.roots.find((root) => root.locator?.root.type === "workspace_primary")
      ?? props.roots.find((root) => root.locator !== null)
      ?? null,
    [props.roots],
  );
  const root_key = primary_root ? `${primary_root.id}:${primary_root.path ?? ""}` : "";

  useEffect(() => {
    let cancelled = false;
    if (!primary_root?.locator) {
      setWorkspaceEntries([]);
      return;
    }
    const target_locator = primary_root.locator;
    void (async () => {
      try {
        if (props.session_id) {
          const result = await files.listSessionResourceFiles(props.session_id, {
            locator: target_locator,
            include_hidden: false,
            include_generated: false,
          });
          if (cancelled) return;
          setWorkspaceEntries(
            result.entries
              .filter((entry: SessionResourceEntry) => entry.kind !== "directory")
              .slice(0, 24)
              .map((entry) => ({ name: entry.display_name, locator: entry.locator })),
          );
        } else if (primary_root.path) {
          const result = await files.listHostFiles(primary_root.path, false);
          if (cancelled) return;
          const base = primary_root.path.replace(/[/\\]+$/, "");
          setWorkspaceEntries(
            result.entries
              .filter((entry) => entry.kind !== "directory")
              .slice(0, 24)
              .map((entry) => ({ name: entry.display_name, host_path: `${base}/${entry.display_name}` })),
          );
        }
      } catch {
        if (!cancelled) setWorkspaceEntries([]);
      }
    })();
    return () => { cancelled = true; };
  }, [files, primary_root, props.session_id, root_key]);

  const suggested = useMemo<readonly SuggestedFile[]>(() => {
    const items: SuggestedFile[] = [];
    const seen = new Set<string>();
    const pushUnique = (item: SuggestedFile) => {
      const dedupe_key = item.name.toLocaleLowerCase();
      if (seen.has(dedupe_key)) return;
      seen.add(dedupe_key);
      items.push(item);
    };

    // 1. 当前会话产物优先展示（最贴近当前正在讨论的交付文件）。
    for (const artifact of session_artifacts) {
      const name = artifact.locator.relative_path.split("/").at(-1) || artifact.title;
      pushUnique({
        id: `artifact:${artifact.locator.relative_path}`,
        name,
        subtitle: `${fileKindLabel(name)} · 会话产物`,
        search_text: `${name} ${artifact.title} ${artifact.locator.relative_path}`.toLocaleLowerCase(),
        on_open: () => props.on_open_session_file(artifact.locator, name),
      });
    }

    // 2. 当前会话消息附件（按最新倒序）。
    const history_items = history?.items ?? [];
    for (let index = history_items.length - 1; index >= 0; index -= 1) {
      const entry = history_items[index];
      if (!entry || entry.type !== "user" || !entry.attachments?.length) continue;
      for (const attachment of entry.attachments) {
        if (attachment.state !== "ready") continue;
        pushUnique({
          id: `attachment:${attachment.attachment_id}`,
          name: attachment.original_name,
          subtitle: `${fileKindLabel(attachment.original_name)} · 会话附件`,
          search_text: attachment.original_name.toLocaleLowerCase(),
          on_open: () => props.on_open_attachment(attachment, entry.attachments ?? [attachment]),
        });
      }
    }

    // 3. 当前工作区目录文件。
    for (const entry of workspace_entries) {
      pushUnique({
        id: `workspace:${entry.locator?.relative_path ?? entry.host_path ?? entry.name}`,
        name: entry.name,
        subtitle: `${fileKindLabel(entry.name)} · 工作区`,
        search_text: entry.name.toLocaleLowerCase(),
        on_open: () => {
          if (entry.locator) props.on_open_session_file(entry.locator, entry.name);
          else if (entry.host_path) props.on_open_host_file(entry.host_path);
        },
      });
    }

    return items;
  }, [
    history?.items,
    props.on_open_attachment,
    props.on_open_host_file,
    props.on_open_session_file,
    session_artifacts,
    workspace_entries,
  ]);

  const trimmed = query.trim();
  const normalized_url = useMemo(() => normalizeInputUrl(trimmed), [trimmed]);
  const filtered = useMemo(() => {
    if (!trimmed) return suggested.slice(0, 12);
    const needle = trimmed.toLocaleLowerCase();
    return suggested.filter((item) => item.search_text.includes(needle));
  }, [suggested, trimmed]);

  function handleSearchKeyDown(event: KeyboardEvent<HTMLInputElement>) {
    if (event.key !== "Enter") return;
    if (normalized_url && props.browser_available) {
      event.preventDefault();
      props.on_open_browser(normalized_url);
      return;
    }
    if (filtered.length > 0) {
      event.preventDefault();
      filtered[0]!.on_open();
    }
  }

  return (
    <div className={styles.root} data-new-tab-key={props.tab_key}>
      <div className={styles.inner}>
        <label className={styles.search_box} aria-label="搜索文件或输入网址">
          <Icon className={styles.search_icon} name="search" size={15} />
          <input
            aria-label="搜索文件或输入网址"
            className={styles.search_input}
            onChange={(event) => setQuery(event.target.value)}
            onKeyDown={handleSearchKeyDown}
            placeholder={props.browser_available ? "搜索文件或输入网址…" : "搜索当前会话或工作区文件…"}
            type="text"
            value={query}
          />
          {query && (
            <button
              aria-label="清空搜索"
              className={styles.clear_button}
              onClick={() => setQuery("")}
              type="button"
            >
              <Icon name="x" size={13} />
            </button>
          )}
        </label>

        {normalized_url && props.browser_available && (
          <button
            className={styles.url_action}
            onClick={() => props.on_open_browser(normalized_url)}
            type="button"
          >
            <Icon name="globe" size={15} />
            <span>在内置浏览器打开 {normalized_url}</span>
          </button>
        )}

        <section className={styles.section} aria-label="快速打开">
          <div className={styles.section_header}>
            <h2>打开</h2>
            <DropdownMenu>
              <DropdownMenuTrigger aria-label="更多打开选项" className={styles.more_trigger} iconOnly size="small" variant="text">
                <Icon name="more" size={15} />
              </DropdownMenuTrigger>
              <DropdownMenuContent align="end" aria-label="更多打开选项">
                <DropdownMenuItem disabled={!props.app_available} onSelect={props.on_open_app}>
                  <Icon name="puzzle" size={15} />
                  <span>插件应用</span>
                </DropdownMenuItem>
                {props.browser_available && (
                  <DropdownMenuItem onSelect={() => props.on_open_browser(undefined)}>
                    <Icon name="globe" size={15} />
                    <span>内置浏览器</span>
                  </DropdownMenuItem>
                )}
                {props.desktop_available && (
                  <DropdownMenuItem onSelect={props.on_open_desktop}>
                    <Icon name="desktop" size={15} />
                    <span>远程桌面</span>
                  </DropdownMenuItem>
                )}
              </DropdownMenuContent>
            </DropdownMenu>
          </div>

          <div className={styles.open_grid}>
            <QuickOpenCard
              icon="message"
              label="Side chat"
              description="共享上下文 · 关闭释放"
              on_click={props.on_open_side_chat}
            />
            <QuickOpenCard
              icon="sidebar-right"
              label="上下文"
              description="用量、产物与任务"
              on_click={props.on_open_context}
            />
            <QuickOpenCard
              disabled={!props.terminal_available}
              icon="terminal"
              label="终端"
              description="当前目录终端"
              on_click={props.on_open_terminal}
            />
            <QuickOpenCard
              disabled={!props.workspace_available}
              icon="folder"
              label="文件"
              description="浏览项目目录"
              on_click={props.on_open_files}
            />
          </div>
        </section>

        <section className={styles.section} aria-label="推荐文件">
          <div className={styles.section_header}>
            <h2>推荐</h2>
          </div>
          {filtered.length > 0 ? (
            <div className={styles.suggested_list}>
              {filtered.map((item) => (
                <button
                  className={styles.suggested_row}
                  key={item.id}
                  onClick={item.on_open}
                  type="button"
                >
                  <span className={styles.file_thumb} aria-hidden="true">
                    <ResourceMaterialIcon className={styles.file_icon} kind="file" name={item.name} />
                  </span>
                  <span className={styles.file_meta}>
                    <strong title={item.name}>{item.name}</strong>
                    <small>{item.subtitle}</small>
                  </span>
                </button>
              ))}
            </div>
          ) : (
            <p className={styles.empty}>
              {trimmed ? `未找到匹配「${trimmed}」的文件` : "当前会话暂无推荐文件，可通过上方卡片开启 Side chat、终端或文件浏览。"}
            </p>
          )}
        </section>
      </div>
    </div>
  );
});

function QuickOpenCard(props: Readonly<{
  icon: IconName;
  label: string;
  description: string;
  disabled?: boolean;
  on_click: () => void;
}>) {
  return (
    <button
      className={styles.open_card}
      disabled={props.disabled}
      onClick={props.on_click}
      title={props.description}
      type="button"
    >
      <span className={styles.open_card_icon} aria-hidden="true">
        <Icon name={props.icon} size={17} />
      </span>
      <span className={styles.open_card_label}>{props.label}</span>
    </button>
  );
}

function fileKindLabel(name: string): string {
  const ext = name.toLocaleLowerCase().split(".").at(-1) ?? "";
  if (["xlsx", "xls", "csv", "tsv"].includes(ext)) return "表格";
  if (["doc", "docx", "rtf"].includes(ext)) return "文档";
  if (["md", "markdown", "mdx"].includes(ext)) return "Markdown";
  if (ext === "pdf") return "PDF";
  if (["png", "jpg", "jpeg", "gif", "webp", "svg", "avif"].includes(ext)) return "图片";
  if (["ts", "tsx", "js", "jsx", "rs", "py", "go", "java", "c", "cpp", "h", "json", "yaml", "yml", "toml", "sh", "sql", "html", "css", "scss"].includes(ext)) return "代码";
  return "文件";
}

function normalizeInputUrl(value: string): string | null {
  if (!value || /\s/.test(value)) return null;
  if (/^https?:\/\//i.test(value)) {
    try {
      const parsed = new URL(value);
      return parsed.hostname ? parsed.toString() : null;
    } catch {
      return null;
    }
  }
  if (/^(localhost|127\.0\.0\.1)(:\d+)?(\/.*)?$/i.test(value) || /^[a-z0-9-]+(\.[a-z0-9-]+)+(\/.*)?$/i.test(value)) {
    // 排除常见文件名后缀（如 report.xlsx、index.ts、notes.md），避免把搜文件名误判成打开网址。
    const ext = value.split("/")[0]!.toLocaleLowerCase().split(".").at(-1) ?? "";
    const file_exts = new Set([
      "md", "txt", "json", "yaml", "yml", "toml", "xml", "csv", "tsv", "xlsx", "xls", "docx", "doc", "pdf",
      "png", "jpg", "jpeg", "gif", "webp", "svg", "ts", "tsx", "js", "jsx", "rs", "py", "go", "css", "scss", "html", "sh", "log", "zip",
    ]);
    if (file_exts.has(ext) && !value.includes("/")) return null;
    const protocol = /^(localhost|127\.0\.0\.1)/i.test(value) ? "http://" : "https://";
    try {
      return new URL(`${protocol}${value}`).toString();
    } catch {
      return null;
    }
  }
  return null;
}
