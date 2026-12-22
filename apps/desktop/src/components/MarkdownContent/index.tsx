import type { ThemePreset } from "../../styles/themePresets";
import { isTauri } from "@tauri-apps/api/core";
import { useMarkdownPlugins } from "./codeTheme";
import { MarkdownCode, MarkdownHtmlOpenContext, MarkdownThemeContext } from "./MarkdownCode";
import {
  Children,
  Component,
  createContext,
  type ComponentProps,
  type ErrorInfo,
  type KeyboardEvent,
  type MouseEvent,
  type ReactNode,
  useContext,
  useEffect,
  useMemo,
  useState,
} from "react";
import {
  Streamdown,
  defaultRehypePlugins,
  type Components,
  type UrlTransform,
} from "streamdown";
import "streamdown/styles.css";
import { openExternalHttpUrl } from "../../native-bridge/openExternalUrl";
import { Button } from "../Button";
import styles from "./index.module.scss";

type MarkdownContentProps = Readonly<{
  theme: ThemePreset;
  text: string;
  is_streaming?: boolean;
  allow_relative_local_resources?: boolean;
  load_local_image?: (reference: string) => Promise<string>;
  on_local_resource_context_menu?: (
    reference: string,
    location: Readonly<{ x: number; y: number }>,
  ) => void;
  on_local_resource_open?: (reference: string) => void;
  on_open_html_in_sidebar?: (html: string, title: string) => void;
}>;

type LocalResourceContextValue = Readonly<{
  load_image?: (reference: string) => Promise<string>;
  menu?: (reference: string, location: Readonly<{ x: number; y: number }>) => void;
  open?: (reference: string) => void;
}>;

const LOCAL_RESOURCE_PREFIX = "https://local-resource.invalid/";
const LocalResourceContext = createContext<LocalResourceContextValue>({});
const markdownComponents = { a: SafeLink, img: SafeImage, ol: OrderedList, code: MarkdownCode } as Components;

function OrderedList({ children, node, start, reversed, style, ...props }: ComponentProps<"ol"> & { node?: MarkdownNode }) {
  const count = node?.children?.filter((child) => child.tagName === "li").length ?? Children.count(children);
  const first = start ?? (reversed ? count : 1);
  const last = first + Math.max(0, count - 1) * (reversed ? -1 : 1);
  const digits = Math.max(String(first).length, String(last).length);
  // 序号仍由浏览器生成；只按位数预留标记及间隔，避免长列表的数字被外层裁剪。
  return <ol {...props} data-streamdown="ordered-list" start={start} reversed={reversed}
    style={{ ...style, paddingInlineStart: `calc(${digits}ch + 1.25em)` }}>{children}</ol>;
}

export function MarkdownContent({
  theme,
  text,
  is_streaming = false,
  allow_relative_local_resources = false,
  load_local_image,
  on_local_resource_context_menu,
  on_local_resource_open,
  on_open_html_in_sidebar,
}: MarkdownContentProps) {
  const plugins = useMarkdownPlugins(text, theme);
  const local_resources = useMemo<LocalResourceContextValue>(() => ({
    load_image: load_local_image,
    menu: on_local_resource_context_menu,
    open: on_local_resource_open,
  }), [load_local_image, on_local_resource_context_menu, on_local_resource_open]);
  const rehype_plugins = useMemo<NonNullable<ComponentProps<typeof Streamdown>["rehypePlugins"]>>(() => {
    const local_plugin: [typeof localResourceRewritePlugin, { allow_relative: boolean }] = [
      localResourceRewritePlugin,
      { allow_relative: allow_relative_local_resources },
    ];
    return [local_plugin, ...Object.values(defaultRehypePlugins), tableColumnsPlugin];
  }, [allow_relative_local_resources]);
  const url_transform = useMemo<UrlTransform>(() => (url) => {
    if (isSafeHttpUrl(url)) return url;
    return isLocalResourceReference(url, allow_relative_local_resources)
      ? `${LOCAL_RESOURCE_PREFIX}${encodeURIComponent(url)}`
      : null;
  }, [allow_relative_local_resources]);
  return (
    <MarkdownBoundary fallback={text}>
      <MarkdownThemeContext.Provider value={theme}>
      <MarkdownHtmlOpenContext.Provider value={on_open_html_in_sidebar ?? null}>
      <LocalResourceContext.Provider value={local_resources}>
        <Streamdown
          key={allow_relative_local_resources ? "local-relative" : "local-explicit"}
          className={styles.markdown}
          components={markdownComponents}
          controls={{ code: { copy: true, download: false }, mermaid: false, table: false }}
          isAnimating={false}
          linkSafety={{ enabled: false }}
          lineNumbers={false}
          mode={is_streaming ? "streaming" : "static"}
          parseIncompleteMarkdown={is_streaming}
          plugins={plugins}
          rehypePlugins={rehype_plugins}
          skipHtml
          urlTransform={url_transform}
        >
          {text}
        </Streamdown>
      </LocalResourceContext.Provider>
      </MarkdownHtmlOpenContext.Provider>
    </MarkdownThemeContext.Provider>
    </MarkdownBoundary>
  );
}

function SafeLink({ href, children, ...props }: ComponentProps<"a">) {
  const local = useContext(LocalResourceContext);
  const safe_href = typeof href === "string" && isSafeHttpUrl(href) ? href : null;
  const local_reference = typeof href === "string" ? decodeLocalResourceReference(href) : null;
  if (local_reference && local.open) {
    return (
      <button
        className={styles.local_link}
        onClick={() => local.open?.(local_reference)}
        onContextMenu={(event) => openLocalMenuFromPointer(event, local, local_reference)}
        onKeyDown={(event) => openLocalMenuFromKeyboard(event, local, local_reference)}
        type="button"
      >
        <span aria-hidden="true">↗</span>{children}
      </button>
    );
  }
  return safe_href ? (
    <a
      {...props}
      href={safe_href}
      onClick={(event) => {
        if (!isTauri()) return;
        event.preventDefault();
        void openExternalHttpUrl(safe_href);
      }}
      target="_blank"
      rel="noopener noreferrer"
    >
      {children}
    </a>
  ) : <span>{children}</span>;
}

function SafeImage({ src, alt }: ComponentProps<"img">) {
  const local = useContext(LocalResourceContext);
  const local_reference = typeof src === "string" ? decodeLocalResourceReference(src) : null;
  if (local_reference && local.load_image) {
    return <LocalImage alt={alt ?? ""} load={local.load_image} onOpen={local.open} reference={local_reference} />;
  }
  return typeof src === "string" && isSafeHttpUrl(src)
    ? <img alt={alt ?? ""} src={src} />
    : <span className={styles.image_unavailable}>{alt || "图片不可用"}</span>;
}

function LocalImage(props: Readonly<{
  alt: string;
  load: (reference: string) => Promise<string>;
  onOpen?: (reference: string) => void;
  reference: string;
}>) {
  const local = useContext(LocalResourceContext);
  const [url, setUrl] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [attempt, setAttempt] = useState(0);
  useEffect(() => {
    let active = true;
    let object_url: string | null = null;
    setFailure(null);
    setUrl(null);
    void props.load(props.reference).then((value) => {
      object_url = value;
      if (active) setUrl(value);
      else URL.revokeObjectURL(value);
    }).catch((error: unknown) => {
      if (active) setFailure(error instanceof Error ? error.message : "图片加载失败。");
    });
    return () => {
      active = false;
      if (object_url) URL.revokeObjectURL(object_url);
    };
  }, [props.load, props.reference, attempt]);
  if (failure) return <span className={styles.image_unavailable}>
    {props.alt && `${props.alt}：`}{failure}
    <Button size="small" variant="text" onClick={() => setAttempt((value) => value + 1)}>重试图片</Button>
  </span>;
  if (!url) return <span className={styles.image_unavailable}>{props.alt || "正在加载图片…"}</span>;
  return props.onOpen ? (
    <button
      className={styles.local_image}
      onClick={() => props.onOpen?.(props.reference)}
      onContextMenu={(event) => openLocalMenuFromPointer(event, local, props.reference)}
      onKeyDown={(event) => openLocalMenuFromKeyboard(event, local, props.reference)}
      type="button"
    >
      <img alt={props.alt} src={url} onError={() => setFailure("图片无法显示，请重试或下载查看。")} />
    </button>
  ) : <img alt={props.alt} src={url} onError={() => setFailure("图片无法显示，请重试或下载查看。")} />;
}

function openLocalMenuFromPointer(
  event: MouseEvent<HTMLElement>,
  local: LocalResourceContextValue,
  reference: string,
) {
  if (!local.menu) return;
  event.preventDefault();
  event.stopPropagation();
  event.currentTarget.focus({ preventScroll: true });
  local.menu(reference, { x: event.clientX, y: event.clientY });
}

function openLocalMenuFromKeyboard(
  event: KeyboardEvent<HTMLElement>,
  local: LocalResourceContextValue,
  reference: string,
) {
  if (!local.menu || (event.key !== "ContextMenu" && !(event.shiftKey && event.key === "F10"))) return;
  event.preventDefault();
  event.stopPropagation();
  const bounds = event.currentTarget.getBoundingClientRect();
  local.menu(reference, { x: bounds.left + 12, y: bounds.bottom });
}

function isSafeHttpUrl(url: string): boolean {
  try {
    const parsed = new URL(url);
    return (parsed.protocol === "http:" || parsed.protocol === "https:") && Boolean(parsed.hostname);
  } catch {
    return false;
  }
}

function isLocalResourceReference(url: string, allow_relative: boolean): boolean {
  try {
    const parsed = new URL(url);
    return parsed.protocol === "file:"
      && !parsed.username
      && !parsed.password
      && !parsed.port
      && (!parsed.hostname || parsed.hostname === "localhost")
      && Boolean(parsed.pathname)
      && !parsed.search
      && !parsed.hash;
  } catch {
    return allow_relative
      && !url.startsWith("#")
      && !url.startsWith("/")
      && !url.startsWith("//")
      && !url.includes(":");
  }
}

type MarkdownNode = Readonly<{
  type?: string;
  tagName?: string;
  value?: string;
  properties?: Record<string, unknown>;
  children?: MarkdownNode[];
}>;

const MAX_TABLE_LABEL_LENGTH = 24;

function tableColumnsPlugin() {
  return (tree: MarkdownNode) => {
    visitMarkdownNodes(tree, (table) => {
      if (table.tagName !== "table") return;
      const rows = table.children?.flatMap((section) =>
        section.children?.filter((row) => row.tagName === "tr") ?? [],
      ) ?? [];
      const [header, ...body] = rows.map((row) =>
        row.children?.filter((cell) => cell.tagName === "th" || cell.tagName === "td") ?? [],
      );
      if (!header || header.length < 2 || !body.length) return;

      header.forEach((heading, column) => {
        const values = body.flatMap((row) => row[column] ? [row[column]] : []);
        const cells = [heading, ...values].map((cell) => ({ cell, length: tableCellLength(cell) }));
        const filled_values = cells.slice(1).filter(({ length }) => length > 0);
        const short_values = filled_values.filter(({ length }) => length <= MAX_TABLE_LABEL_LENGTH);
        const has_long_cell = cells.some(({ length }) => length > MAX_TABLE_LABEL_LENGTH);
        if (heading.properties) {
          heading.properties.className = [has_long_cell ? styles.table_readable : styles.table_compact];
        }

        // 长备注也参与自动列宽计算，较短的理想行宽可避免单个例外挤占其他列。
        const mostly_short = short_values.length > 0 && short_values.length * 4 >= filled_values.length * 3;
        const long_content_class = mostly_short ? styles.table_note : styles.table_prose;
        for (const { cell, length } of cells) {
          const children = cell.children;
          if (!length || !children?.length) continue;
          children.splice(0, children.length, {
            type: "element",
            tagName: "span",
            properties: { className: [length <= MAX_TABLE_LABEL_LENGTH ? styles.table_label : long_content_class] },
            children: [...children],
          });
        }
      });
    });
  };
}

function tableCellLength(cell: MarkdownNode): number {
  let length = 0;
  visitMarkdownNodes(cell, (node) => {
    if (node.tagName === "img" || node.tagName === "br") length += MAX_TABLE_LABEL_LENGTH + 1;
    if (node.type === "text") length += node.value?.trim().length ?? 0;
  });
  return length;
}

function localResourceRewritePlugin(options: Readonly<{ allow_relative: boolean }>) {
  return (tree: MarkdownNode) => {
    visitMarkdownNodes(tree, (node) => {
      if (node.type !== "element" || !node.properties) return;
      const property = node.tagName === "a" ? "href" : node.tagName === "img" ? "src" : null;
      if (!property) return;
      const value = node.properties[property];
      if (typeof value === "string" && isLocalResourceReference(value, options.allow_relative)) {
        node.properties[property] = `${LOCAL_RESOURCE_PREFIX}${encodeURIComponent(value)}`;
      }
    });
  };
}

function visitMarkdownNodes(node: MarkdownNode, visit: (node: MarkdownNode) => void): void {
  visit(node);
  node.children?.forEach((child) => visitMarkdownNodes(child, visit));
}

function decodeLocalResourceReference(value: string): string | null {
  if (!value.startsWith(LOCAL_RESOURCE_PREFIX)) return null;
  try {
    return decodeURIComponent(value.slice(LOCAL_RESOURCE_PREFIX.length));
  } catch {
    return null;
  }
}

class MarkdownBoundary extends Component<
  Readonly<{ fallback: string; children: ReactNode }>,
  Readonly<{ failed: boolean }>
> {
  state = { failed: false };

  static getDerivedStateFromError() {
    return { failed: true };
  }

  componentDidCatch(_error: Error, _info: ErrorInfo): void {
    // The plain-text fallback is intentionally silent and keeps the message usable.
  }

  componentDidUpdate(previous: Readonly<{ fallback: string }>): void {
    if (this.state.failed && previous.fallback !== this.props.fallback) {
      this.setState({ failed: false });
    }
  }

  render() {
    return this.state.failed
      ? <pre className={styles.fallback}>{this.props.fallback}</pre>
      : this.props.children;
  }
}
