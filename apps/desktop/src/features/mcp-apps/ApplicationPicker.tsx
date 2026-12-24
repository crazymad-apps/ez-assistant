import { useEffect, useMemo, useRef, useState, type ReactNode } from 'react';
import type { UiAppSummary } from '@ez-assistant/protocol';
import { Dialog } from '../../components/Dialog';
import { Button } from '../../components/Button';
import { Icon } from '../../components/Icon';
import { gsap, MOTION_EASE, runMotion, useFlipIndicator, useGSAP } from '../../components/Motion';
import type { ResourceTabGroup, ResourceWorkspaceStore } from '../resource-workspace/ResourceWorkspaceStore';
import styles from './ApplicationPicker.module.scss';

type LauncherViewMode = 'grid' | 'list';

const RECENT_APPS_STORAGE_KEY = 'moki:recent-ui-apps:v1';
const VIEW_MODE_STORAGE_KEY = 'moki:app-launcher-view:v1';
const MAX_RECENT_APPS = 12;

function appStableKey(target: UiAppSummary['target']): string {
  return target.type === 'plugin'
    ? `plugin:${target.name}:${target.entry_id}`
    : `mcp:${target.target.server_key}:${target.entry_id}`;
}

function appOriginLabel(target: UiAppSummary['target']): string {
  return target.type === 'plugin' ? target.name : target.target.server_key;
}

function appTone(seed: string): number {
  return Array.from(seed).reduce((acc, ch) => acc + (ch.codePointAt(0) ?? 0), 0) % 8;
}

function appGlyphLabel(title: string): string {
  const trimmed = title.trim();
  if (!trimmed) return 'A';
  const chars = Array.from(trimmed);
  const first = chars[0] ?? 'A';
  // ASCII 字母/数字取前 2 个字符（如 3D / Q8 / AI），中文取首字。
  if (/^[A-Za-z0-9]$/.test(first) && chars[1] && /^[A-Za-z0-9]$/.test(chars[1])) {
    return `${first}${chars[1]}`.toUpperCase();
  }
  return first.toUpperCase();
}

function isSafeIconUrl(value: string | undefined): value is string {
  if (!value) return false;
  return /^https?:\/\//i.test(value) || /^data:image\/(png|jpeg|webp|gif|svg\+xml);/i.test(value);
}

function readRecentKeys(): readonly string[] {
  try {
    const raw = window.localStorage.getItem(RECENT_APPS_STORAGE_KEY);
    if (!raw) return [];
    const parsed: unknown = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.filter((item): item is string => typeof item === 'string') : [];
  } catch {
    return [];
  }
}

function recordRecentKey(key: string): void {
  try {
    const next = [key, ...readRecentKeys().filter((item) => item !== key)].slice(0, MAX_RECENT_APPS);
    window.localStorage.setItem(RECENT_APPS_STORAGE_KEY, JSON.stringify(next));
  } catch {
    // 存储不可用时静默降级。
  }
}

function readPreferredView(): LauncherViewMode {
  try {
    return window.localStorage.getItem(VIEW_MODE_STORAGE_KEY) === 'list' ? 'list' : 'grid';
  } catch {
    return 'grid';
  }
}

function writePreferredView(mode: LauncherViewMode): void {
  try {
    window.localStorage.setItem(VIEW_MODE_STORAGE_KEY, mode);
  } catch {
    // 存储不可用时静默降级。
  }
}

function highlightMatch(text: string, query: string): ReactNode {
  if (!query) return text;
  const lower = text.toLocaleLowerCase();
  const q = query.toLocaleLowerCase();
  const index = lower.indexOf(q);
  if (index === -1) return text;
  return (
    <>
      {text.slice(0, index)}
      <mark className={styles.highlight_mark}>{text.slice(index, index + query.length)}</mark>
      {text.slice(index + query.length)}
    </>
  );
}

function AppSquircleIcon({
  title,
  seed,
  icon,
  size,
}: Readonly<{
  title: string;
  seed: string;
  icon?: string;
  size: 'lg' | 'sm';
}>) {
  const [image_failed, setImageFailed] = useState(false);
  const show_image = !image_failed && isSafeIconUrl(icon);
  return (
    <span
      aria-hidden="true"
      className={styles.app_icon}
      data-image={show_image || undefined}
      data-size={size}
      data-tone={show_image ? undefined : appTone(seed)}
    >
      {show_image ? (
        <img alt="" onError={() => setImageFailed(true)} src={icon} />
      ) : (
        appGlyphLabel(title)
      )}
    </span>
  );
}

export function ApplicationPicker({
  workspace,
  group,
  initial_url = '',
  on_close,
}: {
  workspace: ResourceWorkspaceStore;
  group: ResourceTabGroup;
  initial_url?: string;
  on_close: () => void;
}) {
  const client = workspace.client;
  const search_ref = useRef<HTMLInputElement>(null);
  const url_ref = useRef<HTMLInputElement>(null);
  const canvas_ref = useRef<HTMLDivElement>(null);
  const view_switch_ref = useRef<HTMLDivElement>(null);
  const view_indicator_ref = useRef<HTMLSpanElement>(null);
  const url_quick_ref = useRef<HTMLButtonElement>(null);
  const [url, setUrl] = useState(initial_url);
  const [query, setQuery] = useState('');
  const [preferred_view, setPreferredView] = useState<LauncherViewMode>(readPreferredView);
  const [category, setCategory] = useState<string>('all');
  const [active_index, setActiveIndex] = useState(0);
  const [recent_keys, setRecentKeys] = useState<readonly string[]>(readRecentKeys);
  const [apps, setApps] = useState<UiAppSummary[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [loading, setLoading] = useState(true);
  const [retry, setRetry] = useState(0);

  useEffect(() => {
    const request = new AbortController();
    setLoading(true);
    setError(null);
    if (!client) {
      setLoading(false);
      setError('Runtime 未连接');
      return () => request.abort();
    }
    void client
      .command({ type: 'list_ui_apps' }, { signal: request.signal })
      .then((result) => {
        if (!request.signal.aborted) {
          setApps(result.payload.apps);
          setError(
            result.payload.unavailable_sources.length
              ? `部分应用来源读取失败：${result.payload.unavailable_sources.join('、')}`
              : null,
          );
        }
      })
      .catch(() => {
        if (!request.signal.aborted) setError('应用列表读取失败，请重试。');
      })
      .finally(() => {
        if (!request.signal.aborted) setLoading(false);
      });
    return () => request.abort();
  }, [client, retry]);

  const trimmed_query = query.trim();
  const is_searching = trimmed_query.length > 0;
  // 搜索框有内容时自动切列表；清空后自动还原用户选择的视图（默认平铺网格）。
  const effective_view: LauncherViewMode = is_searching ? 'list' : preferred_view;
  const search_looks_like_url = /^https?:\/\//i.test(trimmed_query);

  const recent_set = useMemo(() => new Set(recent_keys), [recent_keys]);

  const categories = useMemo(() => {
    const items: Array<{ id: string; label: string }> = [{ id: 'all', label: '全部' }];
    const has_recent = apps.some((app) => recent_set.has(appStableKey(app.target)));
    if (has_recent) {
      items.push({ id: 'recent', label: '最近使用' });
    }
    const origin_counts = new Map<string, number>();
    let plugin_count = 0;
    let mcp_count = 0;
    for (const app of apps) {
      const origin = appOriginLabel(app.target);
      origin_counts.set(origin, (origin_counts.get(origin) ?? 0) + 1);
      if (app.target.type === 'plugin') plugin_count += 1;
      else mcp_count += 1;
    }
    if (plugin_count > 0 && mcp_count > 0) {
      items.push({ id: 'type:plugin', label: '插件工作台' });
      items.push({ id: 'type:mcp', label: 'MCP 应用' });
    }
    for (const [origin, count] of origin_counts.entries()) {
      if (count >= 2) {
        items.push({ id: `origin:${origin}`, label: origin });
      }
    }
    return items;
  }, [apps, recent_set]);

  useEffect(() => {
    if (!categories.some((item) => item.id === category)) {
      setCategory('all');
    }
  }, [categories, category]);

  const visible_apps = useMemo(() => {
    const q = trimmed_query.toLocaleLowerCase();
    const filtered = apps.filter((app) => {
      const origin = appOriginLabel(app.target);
      if (q) {
        return (
          app.entry.title.toLocaleLowerCase().includes(q)
          || origin.toLocaleLowerCase().includes(q)
          || app.entry.id.toLocaleLowerCase().includes(q)
        );
      }
      if (category === 'recent') return recent_set.has(appStableKey(app.target));
      if (category === 'type:plugin') return app.target.type === 'plugin';
      if (category === 'type:mcp') return app.target.type === 'mcp';
      if (category.startsWith('origin:')) return origin === category.slice('origin:'.length);
      return true;
    });
    if (!q && category === 'recent') {
      const order = new Map(recent_keys.map((key, index) => [key, index]));
      return [...filtered].sort(
        (left, right) => (order.get(appStableKey(left.target)) ?? 999) - (order.get(appStableKey(right.target)) ?? 999),
      );
    }
    return filtered;
  }, [apps, trimmed_query, category, recent_set, recent_keys]);

  useEffect(() => {
    setActiveIndex(0);
  }, [trimmed_query, category, effective_view]);

  useFlipIndicator({
    active_key: effective_view,
    active_selector: `button[data-view-mode="${effective_view}"]`,
    container_ref: view_switch_ref,
    indicator_ref: view_indicator_ref,
  });

  // 仅在加载完成、视图模式切换或分组切换时播放轻快级联入场，避免连续打字闪烁。
  useGSAP(
    () => {
      const container = canvas_ref.current;
      if (!container || loading) return;
      return runMotion((reduced) => {
        if (reduced) return;
        if (effective_view === 'grid') {
          const tiles = Array.from(container.querySelectorAll<HTMLElement>('[data-launcher-tile]')).slice(0, 15);
          if (tiles.length === 0) return;
          gsap.fromTo(
            tiles,
            { opacity: 0, y: 10, scale: 0.88 },
            {
              opacity: 1,
              y: 0,
              scale: 1,
              duration: 0.22,
              ease: MOTION_EASE.spring,
              stagger: { amount: Math.min(0.13, tiles.length * 0.015), from: 'start' },
              clearProps: 'transform,opacity',
              overwrite: 'auto',
            },
          );
        } else {
          const rows = Array.from(container.querySelectorAll<HTMLElement>('[data-launcher-row]')).slice(0, 10);
          if (rows.length === 0) return;
          gsap.fromTo(
            rows,
            { opacity: 0, y: 6 },
            {
              opacity: 1,
              y: 0,
              duration: 0.18,
              ease: MOTION_EASE.emphasis,
              stagger: { amount: Math.min(0.1, rows.length * 0.014), from: 'start' },
              clearProps: 'transform,opacity',
              overwrite: 'auto',
            },
          );
        }
      }, canvas_ref);
    },
    { dependencies: [loading, effective_view, category], scope: canvas_ref },
  );

  useGSAP(
    () => {
      if (!search_looks_like_url || !url_quick_ref.current) return;
      return runMotion((reduced) => {
        if (reduced || !url_quick_ref.current) return;
        gsap.fromTo(
          url_quick_ref.current,
          { opacity: 0, y: -6, scale: 0.98 },
          {
            opacity: 1,
            y: 0,
            scale: 1,
            duration: 0.18,
            ease: MOTION_EASE.spring,
            clearProps: 'transform,opacity',
            overwrite: 'auto',
          },
        );
      }, url_quick_ref);
    },
    { dependencies: [search_looks_like_url], scope: url_quick_ref },
  );

  function selectView(next: LauncherViewMode) {
    if (next === 'grid' && is_searching) {
      setQuery('');
    }
    setPreferredView(next);
    writePreferredView(next);
  }

  function open(target: UiAppSummary['target'] | { type: 'external'; url: string }) {
    try {
      workspace.openApp(target, {}, undefined, group);
      if (target.type !== 'external') {
        const key = appStableKey(target);
        recordRecentKey(key);
        setRecentKeys(readRecentKeys());
      }
      on_close();
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : '无法打开应用');
    }
  }

  function handleSearchKeyDown(event: React.KeyboardEvent<HTMLInputElement>) {
    if (event.key === 'Escape' && is_searching) {
      event.preventDefault();
      event.stopPropagation();
      setQuery('');
      return;
    }
    if (effective_view !== 'list') return;
    if (event.key === 'ArrowDown' && visible_apps.length > 0) {
      event.preventDefault();
      setActiveIndex((index) => (index + 1) % visible_apps.length);
    } else if (event.key === 'ArrowUp' && visible_apps.length > 0) {
      event.preventDefault();
      setActiveIndex((index) => (index - 1 + visible_apps.length) % visible_apps.length);
    } else if (event.key === 'Enter') {
      event.preventDefault();
      if (search_looks_like_url) {
        open({ type: 'external', url: trimmed_query });
      } else {
        const selected_app = visible_apps[active_index];
        if (selected_app) open(selected_app.target);
      }
    }
  }

  return (
    <Dialog
      aria_label="打开应用"
      backdrop_class_name={styles.backdrop}
      dialog_class_name={styles.dialog}
      initial_focus_ref={initial_url ? url_ref : search_ref}
      motion="gsap"
      on_close={on_close}
    >
      {/* 第一部分：搜索栏 + 视图切换 + 分组筛选胶囊 */}
      <div className={styles.header}>
        <div className={styles.header_row}>
          <div className={styles.search_box}>
            <Icon name="search" size={16} />
            <input
              aria-label="搜索应用"
              className={styles.search_input}
              onChange={(event) => setQuery(event.target.value)}
              onKeyDown={handleSearchKeyDown}
              placeholder="搜索应用名称或插件…"
              ref={search_ref}
              type="search"
              value={query}
            />
            {is_searching && (
              <button
                aria-label="清空应用搜索"
                className={styles.clear_btn}
                onClick={() => {
                  setQuery('');
                  search_ref.current?.focus();
                }}
                type="button"
              >
                <Icon name="x" size={12} />
              </button>
            )}
          </div>

          <div aria-label="切换应用视图" className={styles.view_switch} ref={view_switch_ref} role="group">
            <span aria-hidden="true" className={styles.view_indicator} ref={view_indicator_ref} />
            <button
              aria-label="平铺图标视图"
              aria-pressed={effective_view === 'grid'}
              className={styles.view_btn}
              data-suppressed={is_searching || undefined}
              data-view-mode="grid"
              onClick={() => selectView('grid')}
              title={is_searching ? '清空搜索并返回平铺图标视图' : '平铺图标视图'}
              type="button"
            >
              <Icon name="grid" size={15} />
            </button>
            <button
              aria-label="列表视图"
              aria-pressed={effective_view === 'list'}
              className={styles.view_btn}
              data-view-mode="list"
              onClick={() => selectView('list')}
              title="列表视图"
              type="button"
            >
              <Icon name="list" size={15} />
            </button>
          </div>
        </div>

        {(categories.length > 1 || is_searching) && (
          <div className={styles.filter_bar}>
            <div aria-label="应用分组筛选" className={styles.category_strip} role="group">
              {categories.map((item) => (
                <button
                  aria-pressed={!is_searching && category === item.id}
                  className={styles.category_chip}
                  data-dimmed={is_searching || undefined}
                  key={item.id}
                  onClick={() => {
                    if (is_searching) setQuery('');
                    setCategory(item.id);
                  }}
                  type="button"
                >
                  {item.label}
                </button>
              ))}
            </div>
            <span className={styles.mode_tag} data-searching={is_searching || undefined}>
              {is_searching ? '搜索 · 列表' : effective_view === 'grid' ? '平铺视图' : '列表视图'}
            </span>
          </div>
        )}
      </div>

      {/* 第二部分：默认手机/Mac 平铺图标工作台，可切列表，搜索态自动切列表 */}
      <div className={styles.canvas} ref={canvas_ref}>
        {loading && <p className={styles.state_notice} role="status">正在读取应用…</p>}
        {error && (
          <p className={`${styles.state_notice} ${styles.state_error}`} role="alert">
            <span>{error}</span>
            <Button onClick={() => setRetry((value) => value + 1)} size="small" variant="text">
              重试
            </Button>
          </p>
        )}

        {search_looks_like_url && (
          <button
            className={styles.url_quick_row}
            onClick={() => open({ type: 'external', url: trimmed_query })}
            ref={url_quick_ref}
            type="button"
          >
            <span className={styles.app_icon} data-size="sm" data-tone="7">
              <Icon name="globe" size={16} />
            </span>
            <span className={styles.url_quick_copy}>
              <strong>连接到外部应用</strong>
              <span>{trimmed_query}</span>
            </span>
            <span className={styles.url_quick_pill}>回车连接</span>
          </button>
        )}

        {!loading && visible_apps.length === 0 && !search_looks_like_url && (
          <div className={styles.empty_state}>
            <strong>{is_searching ? `未找到匹配「${trimmed_query}」的应用` : '暂无可用的内置应用'}</strong>
            <p>{is_searching ? '可清空搜索查看全部应用，或在下方输入外部应用地址。' : '可在插件管理中安装带工作台的插件，或在下方连接外部地址。'}</p>
          </div>
        )}

        {visible_apps.length > 0 && effective_view === 'grid' && (
          <div aria-label="平铺应用列表" className={styles.app_grid}>
            {visible_apps.map((app) => {
              const key = appStableKey(app.target);
              const origin = appOriginLabel(app.target);
              return (
                <button
                  className={styles.grid_tile}
                  data-launcher-tile="true"
                  key={key}
                  onClick={() => open(app.target)}
                  title={`${app.entry.title} (${origin})`}
                  type="button"
                >
                  <AppSquircleIcon
                    icon={app.entry.icon}
                    seed={`${origin}:${app.entry.id}`}
                    size="lg"
                    title={app.entry.title}
                  />
                  <span className={styles.tile_name}>{app.entry.title}</span>
                </button>
              );
            })}
          </div>
        )}

        {visible_apps.length > 0 && effective_view === 'list' && (
          <div aria-label="应用列表" className={styles.app_list}>
            {visible_apps.map((app, index) => {
              const key = appStableKey(app.target);
              const origin = appOriginLabel(app.target);
              return (
                <button
                  className={styles.list_row}
                  data-active={index === active_index || undefined}
                  data-launcher-row="true"
                  key={key}
                  onClick={() => open(app.target)}
                  onMouseEnter={() => setActiveIndex(index)}
                  title={`${app.entry.title} (${origin})`}
                  type="button"
                >
                  <AppSquircleIcon
                    icon={app.entry.icon}
                    seed={`${origin}:${app.entry.id}`}
                    size="sm"
                    title={app.entry.title}
                  />
                  <span className={styles.list_title}>{highlightMatch(app.entry.title, trimmed_query)}</span>
                  <span className={styles.list_origin}>{highlightMatch(origin, trimmed_query)}</span>
                </button>
              );
            })}
          </div>
        )}
      </div>

      {/* 底部紧凑区：保留外部 HTTP/HTTPS 应用连接 */}
      <form
        className={styles.footer_form}
        onSubmit={(event) => {
          event.preventDefault();
          open({ type: 'external', url });
        }}
      >
        <div className={styles.url_field_wrap}>
          <Icon name="globe" size={14} />
          <input
            aria-label="外部应用地址"
            className={styles.url_input}
            onChange={(event) => setUrl(event.target.value)}
            placeholder="请输入 HTTP 或 HTTPS 地址"
            ref={url_ref}
            value={url}
          />
        </div>
        <div className={styles.footer_actions}>
          <Button onClick={on_close} type="button" variant="text">
            取消
          </Button>
          <Button disabled={!url.trim()} type="submit" variant="primary">
            连接外部应用
          </Button>
        </div>
      </form>
    </Dialog>
  );
}
