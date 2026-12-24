import { Checkbox } from "../../../components/Checkbox";
import { PluginSettingField } from "./PluginSettingField";
import { ServerEditor } from "./McpSettingsPage/ServerEditor";
import type {
  InstalledPluginSnapshot,
  McpServerSnapshot,
  PluginCategory,
  PluginMarketEntry,
  PluginOperationSnapshot,
  PluginSettingsMutation,
  SkillSummarySnapshot,
} from "@ez-assistant/protocol";
import type { RuntimeClient } from "../../../runtime-client/RuntimeClient";
import { observer } from "mobx-react-lite";
import { useEffect, useMemo, useRef, useState } from "react";
import { Button } from "../../../components/Button";
import { useAppMessage } from "../../../components/AppMessage";
import { DropdownMenu, DropdownMenuContent, DropdownMenuItem, DropdownMenuTrigger } from "../../../components/DropdownMenu";
import { Icon } from "../../../components/Icon";
import { InlineIconButton } from "../../../components/InlineIconButton";
import { gsap, GsapCollapse, MOTION_EASE, runMotion, useFlipIndicator, useGSAP } from "../../../components/Motion";
import { PresenceBoundary } from "../../../components/Presence";
import { SessionActionDialog } from "../../sessions/SessionActionDialog";
import { useRootStore } from "../../../stores/RootStoreContext";
import { PluginOperationDialog, type PluginOperationIntent } from "./PluginOperationDialog";
import {
  isActivePluginOperation,
  pluginOperationActionLabel,
  pluginOperationPercent,
  pluginOperationPhaseLabel,
} from "../../../stores/PluginOperationsStore";
import {
  PLUGIN_CATEGORY_LABELS,
  buildPluginFilterOptions,
  buildPluginShelves,
  computePluginReadiness,
  filterCatalogEntries,
  formatBytes,
  isNewerVersion,
  latestCompatibleVersion,
  marketCompatibility,
  pickFeaturedCandidates,
  pluginAuthor,
  pluginCategory,
  pluginCategoryLabel,
  pluginHasLocalIcon,
  pluginHasUpdate,
  pluginHasWorkbench,
  pluginHomepage,
  pluginIconSha,
  pluginLatestMarketVersion,
  pluginMcpNames,
  pluginMissingConfigCount,
  pluginMissingSoftwareCount,
  pluginOriginLabel,
  pluginReleaseNotes,
  pluginRowSummary,
  pluginSkillNames,
  pluginTags,
  pluginTone,
  type PluginCatalogEntry,
  type PluginCatalogTab,
  type PluginFilterKey,
} from "./pluginCatalogModel";
import styles from "./PluginSettingsPage.module.scss";

type OperationView = Readonly<{
  intent: PluginOperationIntent | null;
  snapshot: PluginOperationSnapshot | null;
  auto_begin?: boolean;
}>;

type DetailTab = "overview" | "capabilities" | "settings";

export type PluginSettingsPageProps = Readonly<{
  onDirtyChange: (dirty: boolean) => void;
  /** `workspace` 在主内容区独立渲染（保留左侧会话栏）；`settings` 在设置弹窗内渲染。 */
  mode?: "workspace" | "settings";
  sidebar_open?: boolean;
  on_toggle_sidebar?: () => void;
  on_close?: () => void;
  /** 在工作区模式下重复点击左侧「插件管理」时递增，用于安全返回列表根视图。 */
  reset_revision?: number;
}>;

export const PluginSettingsPage = observer(function PluginSettingsPage(props: PluginSettingsPageProps) {
  const mode = props.mode ?? "settings";
  const root = useRootStore();
  const show_message = useAppMessage();
  const client = root.local_runtime_client;
  const owner = useRef(client);
  owner.current = client;
  const file_ref = useRef<HTMLInputElement>(null);
  const config_file_ref = useRef<HTMLInputElement>(null);
  const file_request = useRef(0);
  const skills_request = useRef(0);
  const checked_updates = useRef(new Set<string>());
  const page_root_ref = useRef<HTMLDivElement>(null);
  const view_stage_ref = useRef<HTMLDivElement>(null);
  const breadcrumb_ref = useRef<HTMLElement>(null);
  const segmented_ref = useRef<HTMLDivElement>(null);
  const segmented_indicator_ref = useRef<HTMLSpanElement>(null);
  const catalog_body_ref = useRef<HTMLDivElement>(null);
  const hero_body_ref = useRef<HTMLDivElement>(null);
  const hero_stage_ref = useRef<HTMLDivElement>(null);
  const search_pill_ref = useRef<HTMLDivElement>(null);
  const detail_tabs_ref = useRef<HTMLDivElement>(null);
  const detail_tabs_indicator_ref = useRef<HTMLSpanElement>(null);
  const detail_panel_ref = useRef<HTMLDivElement>(null);
  const usage_fill_ref = useRef<HTMLDivElement>(null);
  const nav_direction_ref = useRef<"initial" | "forward" | "back">("initial");
  const prev_tab_ref = useRef<PluginCatalogTab>("marketplace");
  const prev_detail_tab_ref = useRef<DetailTab>("overview");
  const prev_hero_ref = useRef<string | null>(null);
  const prev_filters_ref = useRef<readonly PluginFilterKey[]>([]);

  const [plugins, setPlugins] = useState<readonly InstalledPluginSnapshot[]>([]);
  const [operations, setOperations] = useState<readonly PluginOperationSnapshot[]>([]);
  const [cleanup_blocked, setCleanupBlocked] = useState(false);
  const [market, setMarket] = useState<readonly PluginMarketEntry[] | null>(null);
  const [market_error, setMarketError] = useState(false);

  const [active_tab, setActiveTab] = useState<PluginCatalogTab>("marketplace");
  const [search, setSearch] = useState("");
  const [active_filters, setActiveFilters] = useState<readonly PluginFilterKey[]>([]);
  const [active_category, setActiveCategory] = useState<PluginCategory | null>(null);
  const [icon_retry_tick, setIconRetryTick] = useState(0);
  const [hero_name, setHeroName] = useState<string | null>(null);
  const [hero_paused, setHeroPaused] = useState(false);

  const [selected_name, setSelectedName] = useState<string | null>(null);
  const [detail_tab, setDetailTab] = useState<DetailTab>("overview");
  const [commands_open, setCommandsOpen] = useState(true);
  const [breakdown_open, setBreakdownOpen] = useState(false);
  const [plugin_skills, setPluginSkills] = useState<ReadonlyMap<string, SkillSummarySnapshot>>(new Map());
  const [pending_leave_detail, setPendingLeaveDetail] = useState(false);

  const [operation, setOperation] = useState<OperationView | null>(null);
  const [uploading, setUploading] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [clear_data, setClearData] = useState(false);
  const [files, setFiles] = useState<readonly { path: string; revision: string; size_bytes: number }[]>([]);
  const [file_path, setFilePath] = useState("");
  const [file_value, setFileValue] = useState<File | null>(null);
  const [parameter_dirty, setParameterDirty] = useState<ReadonlySet<string>>(new Set());
  const [mcp_editing, setMcpEditing] = useState<McpServerSnapshot | null>(null);
  const [cancelling_keys, setCancellingKeys] = useState<ReadonlySet<string>>(new Set());

  const operations_store = root.plugin_operations ?? null;
  const operations_revision = operations_store?.revision ?? 0;

  const live_operations: readonly { snapshot: PluginOperationSnapshot; label: string }[] = operations_store
    ? operations.map((item) => {
        const tracked = operations_store.operations.get(item.key);
        return {
          snapshot: tracked?.snapshot ?? item,
          label: tracked?.label ?? (item.committed_names.join("、") || item.key),
        };
      })
    : operations.map((item) => ({ snapshot: item, label: item.committed_names.join("、") || item.key }));
  const extra_active = operations_store
    ? operations_store.active_operations
        .filter((item) => !operations.some((existing) => existing.key === item.snapshot.key))
        .map((item) => ({ snapshot: item.snapshot, label: item.label }))
    : [];
  const all_operations = [...extra_active, ...live_operations];
  const active_operations = all_operations.filter((item) => isActivePluginOperation(item.snapshot));

  const selected = plugins.find((item) => item.name === selected_name) ?? null;
  const selected_identity = selected ? `${selected.name}:${selected.sha256 ?? ""}` : null;
  const selected_identity_ref = useRef(selected_identity);
  selected_identity_ref.current = selected_identity;

  const capabilities = root.local_connection.capabilities ?? null;
  const center_available = capabilities?.mode === "enterprise";
  const market_plugins = market ?? [];
  const selected_market = market_plugins.find((item) => item.name === selected_name) ?? null;
  const selected_market_compat = selected_market ? marketCompatibility(selected_market, capabilities) : null;

  const catalog_entries: readonly PluginCatalogEntry[] = useMemo(() => [
    ...plugins.map((plugin) => ({
      name: plugin.name,
      display_name: plugin.display_name,
      description: plugin.description,
      installed: plugin,
      market: market_plugins.find((item) => item.name === plugin.name) ?? null,
    })),
    ...market_plugins
      .filter((item) => !plugins.some((plugin) => plugin.name === item.name))
      .map((item) => ({
        name: item.name,
        display_name: item.display_name,
        description: item.description,
        installed: null,
        market: item,
      })),
  ], [plugins, market_plugins]);

  const tab_scope_entries = useMemo(
    () => (active_tab === "installed" ? catalog_entries.filter((item) => item.installed !== null) : catalog_entries),
    [catalog_entries, active_tab],
  );
  const category_options = useMemo(() => {
    const counts = new Map<PluginCategory, number>();
    for (const entry of tab_scope_entries) {
      const category = pluginCategory(entry);
      if (category) counts.set(category, (counts.get(category) ?? 0) + 1);
    }
    return (Object.keys(PLUGIN_CATEGORY_LABELS) as PluginCategory[])
      .filter((key) => (counts.get(key) ?? 0) > 0)
      .map((key) => ({ key, label: PLUGIN_CATEGORY_LABELS[key], count: counts.get(key) ?? 0 }));
  }, [tab_scope_entries]);
  const filter_options = useMemo(
    () => buildPluginFilterOptions(tab_scope_entries, capabilities),
    [tab_scope_entries, capabilities],
  );
  const visible_entries = useMemo(
    () => filterCatalogEntries(catalog_entries, { tab: active_tab, query: search, filters: active_filters, category: active_category, capabilities }),
    [catalog_entries, active_tab, search, active_filters, active_category, capabilities],
  );

  const is_filtering = search.trim().length > 0 || active_filters.length > 0 || active_category !== null;
  const shelves = useMemo(
    () => buildPluginShelves(visible_entries, active_tab, capabilities),
    [visible_entries, active_tab, capabilities],
  );
  const featured_candidates = useMemo(
    () => pickFeaturedCandidates(catalog_entries, capabilities),
    [catalog_entries, capabilities],
  );
  const hero_item = useMemo(
    () => featured_candidates.find((item) => item.name === hero_name) ?? featured_candidates[0] ?? null,
    [featured_candidates, hero_name],
  );
  const show_hero = active_tab === "marketplace" && !is_filtering && featured_candidates.length >= 2;
  const installed_count = plugins.length;
  const has_unsaved_draft = parameter_dirty.size > 0 || Boolean(file_path.trim()) || file_value !== null;
  const active_detail_entry = selected_name ? catalog_entries.find((item) => item.name === selected_name) ?? null : null;
  const in_detail = Boolean(selected || selected_market);

  // 工作区模式下打开插件页轻柔浮现。
  useGSAP(
    () => {
      if (mode !== "workspace" || !page_root_ref.current) return;
      return runMotion((reduced) => {
        if (reduced || !page_root_ref.current) return;
        gsap.fromTo(
          page_root_ref.current,
          { opacity: 0, y: 10 },
          {
            opacity: 1,
            y: 0,
            duration: 0.22,
            ease: MOTION_EASE.emphasis,
            clearProps: "transform,opacity",
            overwrite: "auto",
          },
        );
      }, page_root_ref);
    },
    { dependencies: [mode], scope: page_root_ref },
  );

  // 顶部「插件市场 | 已安装」Flip 胶囊滑块（包含视图切换键，返回列表重挂时自动重新测量定位）。
  useFlipIndicator({
    active_key: `${in_detail ? "detail" : "catalog"}:${active_tab}`,
    active_selector: `button[data-catalog-tab="${active_tab}"]`,
    container_ref: segmented_ref,
    indicator_ref: segmented_indicator_ref,
  });

  // 详情页「概览 | 技能与 MCP | 配置与文件」Flip 胶囊滑块。
  useFlipIndicator({
    active_key: `${selected?.name ?? ""}:${detail_tab}`,
    active_selector: `button[data-detail-tab="${detail_tab}"]`,
    container_ref: detail_tabs_ref,
    indicator_ref: detail_tabs_indicator_ref,
  });

  // 列表 <-> 详情方向感切换（前进右滑入，返回左滑回）。
  useGSAP(
    () => {
      const stage = view_stage_ref.current;
      const direction = nav_direction_ref.current;
      if (!stage || direction === "initial") return;
      nav_direction_ref.current = "initial";
      return runMotion((reduced) => {
        if (reduced) return;
        gsap.fromTo(
          stage,
          { opacity: 0, x: direction === "forward" ? 16 : -14 },
          {
            opacity: 1,
            x: 0,
            duration: direction === "forward" ? 0.22 : 0.2,
            ease: MOTION_EASE.emphasis,
            clearProps: "transform,opacity",
            overwrite: "auto",
          },
        );
        if (direction === "forward" && breadcrumb_ref.current) {
          gsap.fromTo(
            breadcrumb_ref.current,
            { opacity: 0, x: 8 },
            {
              opacity: 1,
              x: 0,
              duration: 0.18,
              ease: MOTION_EASE.emphasis,
              clearProps: "transform,opacity",
              overwrite: "auto",
            },
          );
        }
      }, view_stage_ref);
    },
    { dependencies: [in_detail, selected_name], scope: view_stage_ref },
  );

  // 切换「插件市场 / 已安装」时平滑浮现列表区。
  useGSAP(
    () => {
      const previous = prev_tab_ref.current;
      prev_tab_ref.current = active_tab;
      if (previous === active_tab || in_detail || !catalog_body_ref.current) return;
      return runMotion((reduced) => {
        if (reduced || !catalog_body_ref.current) return;
        gsap.fromTo(
          catalog_body_ref.current,
          { opacity: 0, y: 8 },
          {
            opacity: 1,
            y: 0,
            duration: 0.2,
            ease: MOTION_EASE.emphasis,
            clearProps: "transform,opacity",
            overwrite: "auto",
          },
        );
      }, catalog_body_ref);
    },
    { dependencies: [active_tab, in_detail], scope: catalog_body_ref },
  );

  // 精选 Hero 切换插件时，右侧文案顺滑横移 + 选中图标轻弹回正。
  useGSAP(
    () => {
      const current_name = hero_item?.name ?? null;
      const previous = prev_hero_ref.current;
      prev_hero_ref.current = current_name;
      if (!current_name || previous === null || previous === current_name) return;
      return runMotion((reduced) => {
        if (reduced) return;
        if (hero_body_ref.current) {
          gsap.fromTo(
            hero_body_ref.current,
            { opacity: 0, x: 8 },
            {
              opacity: 1,
              x: 0,
              duration: 0.19,
              ease: MOTION_EASE.emphasis,
              clearProps: "transform,opacity",
              overwrite: "auto",
            },
          );
        }
        const active_tile = hero_stage_ref.current?.querySelector<HTMLElement>('[data-active="true"]');
        if (active_tile) {
          gsap.fromTo(
            active_tile,
            { scale: 0.96 },
            {
              scale: 1.08,
              duration: 0.24,
              ease: MOTION_EASE.pop,
              clearProps: "transform",
              overwrite: "auto",
            },
          );
        }
      }, hero_body_ref);
    },
    { dependencies: [hero_item?.name], scope: hero_body_ref },
  );

  // 搜索栏新增筛选 Chip 时轻弹出现。
  useGSAP(
    () => {
      const previous = prev_filters_ref.current;
      prev_filters_ref.current = active_filters;
      const added = active_filters.filter((key) => !previous.includes(key));
      if (added.length === 0 || !search_pill_ref.current) return;
      return runMotion((reduced) => {
        if (reduced || !search_pill_ref.current) return;
        const targets = added
          .map((key) => search_pill_ref.current?.querySelector<HTMLElement>(`[data-filter-chip="${key}"]`))
          .filter((node): node is HTMLElement => Boolean(node));
        if (targets.length === 0) return;
        gsap.fromTo(
          targets,
          { opacity: 0, scale: 0.84 },
          {
            opacity: 1,
            scale: 1,
            duration: 0.17,
            ease: MOTION_EASE.pop,
            clearProps: "transform,opacity",
            overwrite: "auto",
          },
        );
      }, search_pill_ref);
    },
    { dependencies: [active_filters], scope: search_pill_ref },
  );

  // 详情页子 Tab 切换平滑显现。
  useGSAP(
    () => {
      const previous = prev_detail_tab_ref.current;
      prev_detail_tab_ref.current = detail_tab;
      if (previous === detail_tab || !in_detail || !detail_panel_ref.current) return;
      return runMotion((reduced) => {
        if (reduced || !detail_panel_ref.current) return;
        gsap.fromTo(
          detail_panel_ref.current,
          { opacity: 0, y: 6 },
          {
            opacity: 1,
            y: 0,
            duration: 0.18,
            ease: MOTION_EASE.emphasis,
            clearProps: "transform,opacity",
            overwrite: "auto",
          },
        );
      }, detail_panel_ref);
    },
    { dependencies: [detail_tab, in_detail], scope: detail_panel_ref },
  );

  // 打开详情概览时，就绪度进度条顺滑横向拉满。
  useGSAP(
    () => {
      if (!in_detail || detail_tab !== "overview" || !usage_fill_ref.current) return;
      return runMotion((reduced) => {
        if (reduced || !usage_fill_ref.current) return;
        gsap.fromTo(
          usage_fill_ref.current,
          { scaleX: 0, transformOrigin: "left center" },
          {
            scaleX: 1,
            duration: 0.36,
            delay: 0.05,
            ease: MOTION_EASE.emphasis,
            clearProps: "transform",
            overwrite: "auto",
          },
        );
      }, usage_fill_ref);
    },
    { dependencies: [in_detail, selected?.name, detail_tab], scope: usage_fill_ref },
  );

  useEffect(() => {
    if (!show_hero || hero_paused || selected_name) return;
    if (typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
    const timer = window.setInterval(() => {
      setHeroName((current) => {
        const index = featured_candidates.findIndex((item) => item.name === current);
        const next = featured_candidates[(index + 1) % featured_candidates.length];
        return next?.name ?? null;
      });
    }, 7000);
    return () => window.clearInterval(timer);
  }, [show_hero, featured_candidates, hero_paused, selected_name]);

  async function reload(target = client) {
    if (!target) return;
    try {
      const result = await target.command({ type: "list_plugins", payload: {} });
      if (owner.current !== target) return;
      setPlugins(result.payload.plugins);
      setOperations(result.payload.operations);
      operations_store?.syncOperations(result.payload.operations);
      setCleanupBlocked(result.payload.cleanup_blocked);
      return result.payload.plugins;
    } catch (cause: unknown) {
      if (owner.current === target) setError(message(cause));
    }
  }

  function parameterDirty(name: string, dirty: boolean) {
    const next = new Set(parameter_dirty);
    if (dirty) next.add(name);
    else next.delete(name);
    setParameterDirty(next);
    props.onDirtyChange(next.size > 0 || Boolean(file_path.trim()) || file_value !== null);
  }

  async function openMcp(server_key: string) {
    if (parameter_dirty.size > 0 || file_path || file_value) {
      setError("请先保存或清空当前参数和文件草稿。");
      return;
    }
    const target = client;
    const identity = selected_identity_ref.current;
    const name = selected?.name;
    if (!target || !name) return;
    await root.settings.mcp.load();
    if (owner.current !== target || selected_identity_ref.current !== identity) return;
    const server = root.settings.mcp.configuration?.servers.find(
      (item) => item.source.type === "plugin" && item.source.name === name && item.server_key === server_key,
    );
    if (server) {
      root.settings.mcp.clearMessages();
      setMcpEditing(server);
    } else {
      setError("无法读取该 MCP 的当前定义，请重新读取插件配置。");
    }
  }

  async function loadMarket(target = client) {
    if (!target) return;
    try {
      const result = await target.command({ type: "list_plugin_market", payload: {} });
      if (owner.current === target) {
        setMarket(result.payload.plugins);
        setMarketError(false);
      }
    } catch {
      if (owner.current === target) setMarketError(true);
    }
  }

  async function loadFiles(plugin: InstalledPluginSnapshot, target = client) {
    const request = ++file_request.current;
    const identity = `${plugin.name}:${plugin.sha256 ?? ""}`;
    if (!target || !plugin.sha256) return;
    try {
      const result = await target.listPluginConfigFiles(plugin.name, plugin.sha256);
      if (owner.current === target && request === file_request.current && selected_identity_ref.current === identity) {
        setFiles(result.files);
      }
    } catch (cause: unknown) {
      if (owner.current === target && request === file_request.current && selected_identity_ref.current === identity) {
        setError(message(cause));
      }
    }
  }

  async function loadPluginSkills(plugin: InstalledPluginSnapshot, target = client) {
    const request = ++skills_request.current;
    const identity = `${plugin.name}:${plugin.sha256 ?? ""}`;
    if (!target || !plugin.sha256 || plugin.skills.length === 0) {
      setPluginSkills(new Map());
      return;
    }
    try {
      const result = await target.command({ type: "list_skills", payload: { include_plugins: true } });
      if (owner.current !== target || request !== skills_request.current || selected_identity_ref.current !== identity) {
        return;
      }
      const next = new Map<string, SkillSummarySnapshot>();
      for (const skill of result.payload.snapshot.skills) {
        if (skill.plugin_name === plugin.name) {
          next.set(skill.name, skill);
        }
      }
      setPluginSkills(next);
    } catch {
      // 技能描述属于增强展示，不可用时安静降级为包清单中的技能名称。
      if (owner.current === target && request === skills_request.current && selected_identity_ref.current === identity) {
        setPluginSkills(new Map());
      }
    }
  }

  useEffect(() => {
    ++file_request.current;
    ++skills_request.current;
    checked_updates.current.clear();
    setMcpEditing(null);
    setParameterDirty(new Set());
    setPlugins([]);
    setOperations([]);
    setCleanupBlocked(false);
    setMarket(null);
    setMarketError(false);
    setSearch("");
    setActiveFilters([]);
    setActiveCategory(null);
    setSelectedName(null);
    setOperation(null);
    setFiles([]);
    setPluginSkills(new Map());
    void reload(client);
    if (center_available) void loadMarket(client);
  }, [client, center_available]);

  useEffect(() => {
    ++file_request.current;
    ++skills_request.current;
    setFiles([]);
    setPluginSkills(new Map());
    setParameterDirty(new Set());
    setFilePath("");
    setFileValue(null);
    setDetailTab("overview");
    setCommandsOpen(true);
    setBreakdownOpen(false);
    if (selected) {
      void loadFiles(selected);
      void loadPluginSkills(selected);
    }
  }, [selected?.name, selected?.sha256, client]);

  useEffect(() => {
    if (operations_revision > 0) void reload(client);
  }, [operations_revision, client]);

  useEffect(() => {
    if (!props.reset_revision) return;
    if (mcp_editing) {
      setMcpEditing(null);
      return;
    }
    if (selected_name) {
      requestLeaveDetail();
    }
  }, [props.reset_revision]);

  useEffect(() => {
    if (!client || !market || operation || busy || uploading || active_operations.length > 0) return;
    const candidate = plugins.find((plugin) => {
      const entry = market.find((item) => item.name === plugin.name);
      const latest = entry ? latestCompatibleVersion(entry, capabilities) : null;
      return plugin.origin.type === "center" && plugin.sha256 && plugin.version && latest && latest.sha256 !== plugin.sha256
        && isNewerVersion(latest.version, plugin.version)
        && !checked_updates.current.has(`${plugin.name}:${plugin.sha256}:${latest.sha256}`);
    });
    if (!candidate?.sha256) return;
    const entry = market.find((item) => item.name === candidate.name);
    const latest = entry ? latestCompatibleVersion(entry, capabilities) : null;
    if (!latest) return;
    checked_updates.current.add(`${candidate.name}:${candidate.sha256}:${latest.sha256}`);
    void prepareMarket(candidate.name, candidate.sha256);
  }, [client, market, plugins, operation, busy, uploading, capabilities]);

  async function inspect(file: File, active_sha256?: string | null) {
    if (!client) return;
    const lower = file.name.toLowerCase();
    const format = lower.endsWith(".zip") ? "zip" : lower.endsWith(".tar.gz") || lower.endsWith(".tgz") ? "tar_gzip" : null;
    if (!format) {
      setError("请选择 .zip、.tar.gz 或 .tgz 插件包。");
      return;
    }
    setUploading(true);
    setError(null);
    try {
      const selection = await client.inspectPluginPackage(file, format);
      if (owner.current === client) {
        const active = plugins.find((item) => item.name === selection.name);
        setOperation({
          intent: {
            type: "install",
            packages: [{ ...selection, expected_active_sha256: active_sha256 === undefined ? active?.sha256 ?? null : active_sha256 }],
            file,
          },
          snapshot: null,
        });
      }
    } catch (cause: unknown) {
      if (owner.current === client) setError(message(cause));
    } finally {
      if (owner.current === client) setUploading(false);
      if (file_ref.current) file_ref.current.value = "";
    }
  }

  async function prepareMarket(name: string, expected_active_sha256: string | null) {
    if (!client) return;
    setBusy(true);
    setError(null);
    try {
      const result = await client.command({ type: "resolve_plugin_package", payload: { name, expected_active_sha256 } });
      if (owner.current === client) {
        const current_version = plugins.find((item) => item.name === name && item.sha256 === expected_active_sha256)?.version;
        if (
          expected_active_sha256 === result.payload.sha256
          || (expected_active_sha256 && current_version && !isNewerVersion(result.payload.version, current_version))
        ) {
          show_message("插件已是最新版本。");
        } else {
          setOperation({
            intent: { type: "install", packages: [result.payload] },
            snapshot: null,
            auto_begin: expected_active_sha256 !== null,
          });
        }
      }
    } catch (cause: unknown) {
      if (owner.current === client) setError(message(cause));
    } finally {
      if (owner.current === client) setBusy(false);
    }
  }

  async function mutate(plugin: InstalledPluginSnapshot, mutation: PluginSettingsMutation): Promise<boolean> {
    if (!client || !plugin.sha256) return false;
    setBusy(true);
    setError(null);
    try {
      const result = await client.command({
        type: "mutate_plugin_settings",
        payload: {
          name: plugin.name,
          expected_active_sha256: plugin.sha256,
          expected_revision: plugin.settings_revision,
          mutation,
        },
      });
      if (owner.current !== client) return false;
      setPlugins((current) => current.map((item) => (item.name === plugin.name ? result.payload.plugin : item)));
      show_message("插件设置已保存。");
      await reload(client);
      return true;
    } catch (cause: unknown) {
      if (owner.current === client) setError(message(cause));
      return false;
    } finally {
      if (owner.current === client) setBusy(false);
    }
  }

  async function uploadConfig() {
    if (!client || !selected?.sha256 || !file_value || !file_path.trim()) return;
    setBusy(true);
    setError(null);
    try {
      const current = files.find((item) => item.path === file_path.trim());
      await client.uploadPluginConfigFile(selected.name, selected.sha256, file_path.trim(), current?.revision ?? "absent", file_value);
      if (owner.current !== client) return;
      setFileValue(null);
      setFilePath("");
      show_message("原生配置文件已保存。");
      if (config_file_ref.current) config_file_ref.current.value = "";
      props.onDirtyChange(parameter_dirty.size > 0);
      await loadFiles(selected, client);
      await reload(client);
    } catch (cause: unknown) {
      if (owner.current === client) setError(message(cause));
    } finally {
      if (owner.current === client) setBusy(false);
    }
  }

  async function retryOperation(view: OperationView) {
    if (!client) return;
    setOperation(null);
    const latest = await reload(client);
    if (!latest || owner.current !== client || !view.intent) return;
    if (view.intent.type === "uninstall") {
      const name = view.intent.name;
      const current = latest.find((item) => item.name === name);
      if (current?.sha256) setOperation({ intent: { ...view.intent, sha256: current.sha256 }, snapshot: null });
      else show_message("插件已卸载，请刷新列表查看。");
      return;
    }
    const first = view.intent.packages[0];
    if (!first) return;
    const current_sha = latest.find((item) => item.name === first.name)?.sha256 ?? null;
    if (view.intent.file) {
      await inspect(view.intent.file, current_sha);
    } else {
      await prepareMarket(first.name, current_sha);
    }
  }

  async function cancelBackground(key: string) {
    if (!client || cancelling_keys.has(key)) return;
    setCancellingKeys((current) => new Set(current).add(key));
    setError(null);
    try {
      if (operations_store) {
        await operations_store.cancelOperation(client, key);
      } else {
        await client.command({ type: "cancel_plugin_operation", payload: { key } });
      }
      await reload(client);
    } catch (cause: unknown) {
      if (owner.current === client) setError(message(cause));
    } finally {
      setCancellingKeys((current) => {
        const next = new Set(current);
        next.delete(key);
        return next;
      });
    }
  }

  function toggleFilter(key: PluginFilterKey) {
    setActiveFilters((current) => (current.includes(key) ? current.filter((item) => item !== key) : [...current, key]));
  }

  function clearSearchAndFilters() {
    setSearch("");
    setActiveFilters([]);
    setActiveCategory(null);
  }

  function openDetail(name: string) {
    nav_direction_ref.current = "forward";
    setError(null);
    setSelectedName(name);
    setClearData(false);
    setFiles([]);
  }

  function leaveDetailNow() {
    nav_direction_ref.current = "back";
    setPendingLeaveDetail(false);
    setSelectedName(null);
    setFiles([]);
    setFilePath("");
    setFileValue(null);
    setParameterDirty(new Set());
    setError(null);
    props.onDirtyChange(false);
  }

  function requestLeaveDetail() {
    if (has_unsaved_draft) {
      setPendingLeaveDetail(true);
      return;
    }
    leaveDetailNow();
  }

  async function refreshAll() {
    setError(null);
    setIconRetryTick((tick) => tick + 1);
    await reload();
    if (center_available) await loadMarket();
    if (selected) {
      await loadFiles(selected);
      await loadPluginSkills(selected);
    }
  }

  if (mcp_editing) {
    const editor = (
      <ServerEditor
        back_label="返回插件详情"
        key={`${mcp_editing.source.type}:${mcp_editing.server_key}`}
        onDelete={() => undefined}
        onDirtyChange={props.onDirtyChange}
        onDone={() => {
          setMcpEditing(null);
          void reload();
        }}
        revision={root.settings.mcp.configuration?.revision ?? "absent"}
        server={mcp_editing}
      />
    );
    if (mode === "workspace") {
      return (
        <section aria-label="插件 MCP 配置" className={styles.workspace_page}>
          <div className={styles.workspace_topbar} data-sidebar-open={props.sidebar_open !== false} data-tauri-drag-region="deep">
            {props.sidebar_open === false && props.on_toggle_sidebar && (
              <InlineIconButton icon="sidebar-left" label="展开侧栏" onClick={props.on_toggle_sidebar} />
            )}
            <nav aria-label="插件导航" className={styles.breadcrumb}>
              <button className={styles.breadcrumb_link} onClick={() => setMcpEditing(null)} type="button">插件</button>
              <span aria-hidden="true" className={styles.breadcrumb_sep}>/</span>
              <span className={styles.breadcrumb_current}>{selected?.name ?? mcp_editing.server_key}</span>
            </nav>
          </div>
          <div className={styles.workspace_scroller}>
            <div className={styles.mcp_editor_shell}>{editor}</div>
          </div>
        </section>
      );
    }
    return editor;
  }

  const selected_update = selected && active_detail_entry ? pluginHasUpdate(active_detail_entry, capabilities) : null;
  const selected_readiness = selected?.sha256 ? computePluginReadiness(selected, plugin_skills) : null;
  const selected_needs_setup = selected?.sha256
    ? pluginMissingConfigCount(selected) > 0 || pluginMissingSoftwareCount(selected) > 0
    : false;
  const selected_has_inline_fields = Boolean(
    selected?.sha256 && (selected.configuration.length > 0 || selected.external_software.length > 0),
  );

  function renderPluginRow(item: PluginCatalogEntry) {
    const installed = item.installed;
    const active_sha = installed?.sha256 ?? null;
    const market_compat = item.market ? marketCompatibility(item.market, capabilities) : null;
    const can_install_market = !item.market || Boolean(market_compat?.compatible);
    const update_available = pluginHasUpdate(item, capabilities);
    const summary = pluginRowSummary(item, capabilities);
    const missing_setup = installed?.sha256 && installed.enabled
      ? pluginMissingConfigCount(installed) > 0 || pluginMissingSoftwareCount(installed) > 0
      : false;

    const icon_sha = pluginIconSha(item, capabilities);
    const has_local_icon = pluginHasLocalIcon(item);
    const has_workbench = pluginHasWorkbench(item, capabilities);

    return (
      <article className={styles.plugin_item} key={item.name}>
        <PluginGlyph
          client={client}
          has_local_icon={has_local_icon}
          icon_sha={icon_sha}
          installed_sha={installed?.sha256 ?? null}
          name={item.display_name}
          plugin_name={item.name}
          retry_tick={icon_retry_tick}
          size="sm"
          tone={pluginTone(item.name)}
        />
        <div className={styles.plugin_copy}>
          <div className={styles.plugin_title_row}>
            <strong>{item.display_name}</strong>
            {update_available && <span className={styles.pill_badge} data-tone="primary">有更新</span>}
            {!update_available && missing_setup && <span className={styles.pill_badge} data-tone="warning">待配置</span>}
            {!update_available && !missing_setup && installed?.sha256 && !installed.enabled && (
              <span className={styles.pill_badge} data-tone="muted">已停用</span>
            )}
            {!update_available && !missing_setup && installed && !installed.sha256 && (
              <span className={styles.pill_badge} data-tone="muted">保留数据</span>
            )}
            {!update_available && !missing_setup && has_workbench && (!installed || (installed.sha256 && installed.enabled)) && (
              <span className={styles.pill_badge} data-tone="subtle">工作台</span>
            )}
            {!installed && market_compat && !market_compat.compatible && (
              <span className={styles.pill_badge} data-tone="muted">不兼容</span>
            )}
          </div>
          <small title={summary}>{summary}</small>
        </div>
        <button
          aria-label={`查看 ${item.display_name} 详情`}
          className={styles.card_hit_area}
          onClick={() => openDetail(item.name)}
          type="button"
        />
        {active_sha && installed ? (
          <DropdownMenu className={styles.item_action}>
            <DropdownMenuTrigger aria-label={`操作 ${item.display_name}`} className={styles.row_action_btn} iconOnly variant="text">
              <Icon name="more-vertical" size={16} />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" aria-label={`${item.display_name} 操作`}>
              <DropdownMenuItem
                disabled={busy}
                onSelect={() => void mutate(installed, { type: "set_enabled", enabled: !installed.enabled })}
              >
                <span className={styles.menu_icon}>
                  <Icon name={installed.enabled ? "stop" : "check"} size={installed.enabled ? 16 : 16} />
                </span>
                {installed.enabled ? "停用插件" : "启用插件"}
              </DropdownMenuItem>
              {item.market ? (
                <DropdownMenuItem disabled={busy} onSelect={() => void prepareMarket(item.name, active_sha)}>
                  <span className={styles.menu_icon}><Icon name="refresh" size={15} /></span>
                  检查更新
                </DropdownMenuItem>
              ) : (
                <DropdownMenuItem disabled={busy || uploading} onSelect={() => file_ref.current?.click()}>
                  <span className={styles.menu_icon}><Icon name="upload" size={15} /></span>
                  上传新版本
                </DropdownMenuItem>
              )}
              <DropdownMenuItem
                className={styles.menu_danger}
                disabled={busy}
                onSelect={() => {
                  setClearData(false);
                  setOperation({
                    intent: { type: "uninstall", name: item.name, sha256: active_sha, clear_data: false },
                    snapshot: null,
                  });
                }}
              >
                <span className={styles.menu_icon}><Icon name="trash" size={15} /></span>
                卸载插件…
              </DropdownMenuItem>
            </DropdownMenuContent>
          </DropdownMenu>
        ) : (
          <Button
            aria-label={`${item.market ? "安装" : "上传"} ${item.display_name}`}
            className={`${styles.item_action} ${styles.row_action_btn}`}
            disabled={busy || uploading || !can_install_market}
            iconOnly
            onClick={() => (item.market ? void prepareMarket(item.name, null) : file_ref.current?.click())}
            title={item.market ? (market_compat?.detail ?? "安装插件") : "上传同名插件包"}
            variant="text"
          >
            <Icon name="plus" size={17} />
          </Button>
        )}
      </article>
    );
  }

  function renderHeroBanner() {
    if (!hero_item || featured_candidates.length < 2) return null;
    const hero_installed = hero_item.installed;
    const hero_active_sha = hero_installed?.sha256 ?? null;
    const hero_compat = hero_item.market ? marketCompatibility(hero_item.market, capabilities) : null;
    const hero_update = pluginHasUpdate(hero_item, capabilities);
    const hero_can_install = !hero_item.market || Boolean(hero_compat?.compatible);
    const hero_skills_count = pluginSkillNames(hero_item, capabilities).length;
    const hero_mcp_count = pluginMcpNames(hero_item, capabilities).length;
    const hero_fallback_desc = [
      hero_skills_count > 0 && `提供 ${hero_skills_count} 项技能`,
      hero_mcp_count > 0 && `${hero_mcp_count} 个 MCP 工具服务`,
      pluginHasWorkbench(hero_item, capabilities) && "内置交互工作台",
    ].filter(Boolean).join(" · ") || "一键扩展 Moki 的专业工作流与工具能力。";
    const hero_category_label = pluginCategoryLabel(hero_item);

    let primary_label = "安装";
    let primary_icon: "plus" | "check" | "refresh" | null = "plus";
    let primary_disabled = busy || uploading;
    let primary_action = () => {
      if (hero_item.market) void prepareMarket(hero_item.name, null);
      else file_ref.current?.click();
    };
    let primary_secondary_style = false;

    if (hero_active_sha && hero_installed) {
      if (hero_update) {
        primary_label = `更新至 ${hero_update.version}`;
        primary_icon = "refresh";
        primary_action = () => void prepareMarket(hero_item.name, hero_active_sha);
      } else if (!hero_installed.enabled) {
        primary_label = "启用插件";
        primary_icon = "check";
        primary_action = () => void mutate(hero_installed, { type: "set_enabled", enabled: true });
      } else {
        primary_label = "已安装";
        primary_icon = "check";
        primary_secondary_style = true;
        primary_action = () => openDetail(hero_item.name);
      }
    } else if (!hero_can_install) {
      primary_label = hero_compat?.reason ?? "暂不支持";
      primary_disabled = true;
    }

    return (
      <GsapCollapse open={show_hero}>
        <section
          aria-label="精选推荐插件"
          className={styles.hero_card}
          onBlur={() => setHeroPaused(false)}
          onFocus={() => setHeroPaused(true)}
          onMouseEnter={() => setHeroPaused(true)}
          onMouseLeave={() => setHeroPaused(false)}
        >
          <div className={styles.hero_stage} ref={hero_stage_ref}>
            <div className={styles.hero_tiles}>
              {featured_candidates.map((candidate, index) => {
                const is_current = candidate.name === hero_item.name;
                return (
                  <button
                    aria-label={`预览精选插件 ${candidate.display_name}`}
                    aria-pressed={is_current}
                    className={styles.hero_tile}
                    data-active={is_current}
                    data-slot={index}
                    key={candidate.name}
                    onClick={() => setHeroName(candidate.name)}
                    title={candidate.display_name}
                    type="button"
                  >
                    <PluginGlyph
                      client={client}
                      has_local_icon={pluginHasLocalIcon(candidate)}
                      icon_sha={pluginIconSha(candidate, capabilities)}
                      installed_sha={candidate.installed?.sha256 ?? null}
                      name={candidate.display_name}
                      plugin_name={candidate.name}
                      retry_tick={icon_retry_tick}
                      size="md"
                      tone={pluginTone(candidate.name)}
                    />
                  </button>
                );
              })}
            </div>
          </div>
          <div className={styles.hero_body} ref={hero_body_ref}>
            <span className={styles.hero_eyebrow}>{hero_category_label ? `精选推荐 · ${hero_category_label}` : "精选推荐"}</span>
            <h2 className={styles.hero_title}>{hero_item.display_name}</h2>
            <p className={styles.hero_desc}>{hero_item.description || hero_fallback_desc}</p>
            <div className={styles.hero_actions}>
              <button
                className={primary_secondary_style ? styles.pill_btn_installed : styles.pill_btn_primary}
                disabled={primary_disabled}
                onClick={primary_action}
                title={hero_compat?.detail ?? undefined}
                type="button"
              >
                {primary_icon && <Icon name={primary_icon} size={15} />}
                <span>{primary_label}</span>
              </button>
              <button
                className={styles.pill_btn_secondary}
                onClick={() => openDetail(hero_item.name)}
                type="button"
              >
                详情
              </button>
            </div>
          </div>
        </section>
      </GsapCollapse>
    );
  }

  function renderConfigurationAndSoftwareFields(plugin: InstalledPluginSnapshot, compact: boolean) {
    return (
      <>
        {(plugin.configuration.length > 0 || !compact) && (
          <section className={styles.detail_card}>
            <div className={styles.detail_card_head}>
              <h3>配置参数</h3>
              {plugin.configuration.length > 0 && (
                <span className={styles.count_pill}>{plugin.configuration.length}</span>
              )}
            </div>
            {plugin.configuration.length === 0 ? (
              <p className={styles.muted_copy}>
                {plugin.mcp.length > 0 || (plugin.ui?.entries.length ?? 0) > 0
                  ? "配置项已收敛至插件右侧工作台（无需在此填写平铺参数），请在会话中打开该插件工作台的「设置」面板进行可视化配置。"
                  : "该插件无需额外平铺配置参数。"}
              </p>
            ) : (
              <div className={styles.field_stack}>
                {plugin.configuration.map((field) => (
                  <PluginSettingField
                    busy={busy}
                    is_set={field.is_set}
                    key={`${plugin.name}:${field.name}`}
                    label={field.label}
                    onDirtyChange={(dirty) => parameterDirty(`parameter:${field.name}`, dirty)}
                    onSave={(value) => mutate(plugin, { type: "set_parameter", name: field.name, value })}
                    secret={field.secret}
                  />
                ))}
              </div>
            )}
          </section>
        )}

        {(plugin.external_software.length > 0 || !compact) && (
          <section className={styles.detail_card}>
            <div className={styles.detail_card_head}>
              <h3>外部软件路径</h3>
              {plugin.external_software.length > 0 && (
                <span className={styles.count_pill}>{plugin.external_software.length}</span>
              )}
            </div>
            {plugin.external_software.length === 0 ? (
              <p className={styles.muted_copy}>该插件无需额外外部软件。</p>
            ) : (
              <div className={styles.field_stack}>
                {plugin.external_software.map((field) => {
                  const status_text = field.configured_path
                    ? `已设置：${field.configured_path}`
                    : field.detected_path
                      ? `已自动探测：${field.detected_path}`
                      : "未设置";
                  return (
                    <PluginSettingField
                      busy={busy}
                      can_clear={Boolean(field.configured_path)}
                      download_url={field.download_url}
                      instructions={field.instructions}
                      is_set={field.is_set}
                      key={`${plugin.name}:${field.name}`}
                      label={field.display_name}
                      onDirtyChange={(dirty) => parameterDirty(`software:${field.name}`, dirty)}
                      onSave={(value) => mutate(plugin, { type: "set_software_path", name: field.name, value })}
                      placeholder={
                        field.detected_path && !field.configured_path
                          ? "留空使用自动探测路径，或输入自定义路径"
                          : "输入可执行文件绝对路径"
                      }
                      status_text={status_text}
                    />
                  );
                })}
              </div>
            )}
          </section>
        )}
      </>
    );
  }

  function renderDetailView() {
    if (selected) {
      const detail_entry: PluginCatalogEntry = active_detail_entry ?? {
        name: selected.name,
        display_name: selected.display_name,
        description: selected.description,
        installed: selected,
        market: selected_market,
      };
      const origin_label = pluginOriginLabel(detail_entry);
      const category_label = pluginCategoryLabel(detail_entry);
      const tags = pluginTags(detail_entry);
      const author = pluginAuthor(detail_entry, capabilities);
      const homepage = pluginHomepage(detail_entry, capabilities);
      const release_notes = pluginReleaseNotes(detail_entry, capabilities);
      const status_label = !selected.sha256
        ? "已卸载，保留数据"
        : selected.package_state === "available"
          ? selected.enabled
            ? "已启用"
            : "已停用"
          : "包异常";
      const ui_entries = selected.ui?.entries ?? [];

      return (
        <div className={styles.detail_container}>
          {mode === "settings" && (
            <nav aria-label="插件导航" className={styles.inline_breadcrumb} ref={breadcrumb_ref}>
              <button className={styles.breadcrumb_link} onClick={requestLeaveDetail} type="button">插件</button>
              <span aria-hidden="true" className={styles.breadcrumb_sep}>/</span>
              <span className={styles.breadcrumb_current}>{selected.name}</span>
            </nav>
          )}

          <header className={styles.detail_hero}>
            <div className={styles.detail_hero_row}>
              <div className={styles.detail_identity}>
                <PluginGlyph
                  client={client}
                  has_local_icon={pluginHasLocalIcon(detail_entry)}
                  icon_sha={pluginIconSha(detail_entry, capabilities)}
                  installed_sha={selected.sha256 ?? null}
                  name={selected.display_name}
                  plugin_name={selected.name}
                  retry_tick={icon_retry_tick}
                  size="lg"
                  tone={pluginTone(selected.name)}
                />
                <div className={styles.detail_title_group}>
                  <h1 className={styles.detail_title}>{selected.display_name}</h1>
                  <span className={styles.detail_subtitle_id}>{selected.name}</span>
                </div>
              </div>
              <div className={styles.detail_hero_actions}>
                {selected.sha256 ? (
                  <>
                    <span
                      className={styles.status_pill}
                      data-tone={
                        selected.package_state !== "available"
                          ? "danger"
                          : selected.enabled
                            ? "active"
                            : "muted"
                      }
                    >
                      {selected.enabled && selected.package_state === "available" && <Icon name="check" size={14} />}
                      <span>{status_label}</span>
                    </span>
                    {selected_update && (
                      <button
                        className={styles.pill_btn_primary}
                        disabled={busy}
                        onClick={() => void prepareMarket(selected.name, selected.sha256)}
                        type="button"
                      >
                        <Icon name="refresh" size={14} />
                        <span>更新至 {selected_update.version}</span>
                      </button>
                    )}
                    <DropdownMenu>
                      <DropdownMenuTrigger aria-label={`操作 ${selected.display_name}`} className={styles.row_action_btn} iconOnly variant="text">
                        <Icon name="more-vertical" size={17} />
                      </DropdownMenuTrigger>
                      <DropdownMenuContent align="end" aria-label={`${selected.display_name} 操作`}>
                        <DropdownMenuItem
                          disabled={busy}
                          onSelect={() => void mutate(selected, { type: "set_enabled", enabled: !selected.enabled })}
                        >
                          <span className={styles.menu_icon}><Icon name={selected.enabled ? "stop" : "check"} size={15} /></span>
                          {selected.enabled ? "停用插件" : "启用插件"}
                        </DropdownMenuItem>
                        {market_plugins.some((item) => item.name === selected.name) ? (
                          <DropdownMenuItem disabled={busy} onSelect={() => void prepareMarket(selected.name, selected.sha256)}>
                            <span className={styles.menu_icon}><Icon name="refresh" size={15} /></span>
                            检查中心更新
                          </DropdownMenuItem>
                        ) : (
                          <DropdownMenuItem disabled={busy || uploading} onSelect={() => file_ref.current?.click()}>
                            <span className={styles.menu_icon}><Icon name="upload" size={15} /></span>
                            上传新版本
                          </DropdownMenuItem>
                        )}
                        <DropdownMenuItem
                          className={styles.menu_danger}
                          disabled={busy}
                          onSelect={() => {
                            setClearData(false);
                            setOperation({
                              intent: { type: "uninstall", name: selected.name, sha256: selected.sha256!, clear_data: false },
                              snapshot: null,
                            });
                          }}
                        >
                          <span className={styles.menu_icon}><Icon name="trash" size={15} /></span>
                          卸载插件…
                        </DropdownMenuItem>
                      </DropdownMenuContent>
                    </DropdownMenu>
                  </>
                ) : selected.origin.type === "center" ? (
                  <button
                    className={styles.pill_btn_primary}
                    disabled={busy}
                    onClick={() => void prepareMarket(selected.name, null)}
                    type="button"
                  >
                    <Icon name="plus" size={15} />
                    <span>从中心重新安装</span>
                  </button>
                ) : (
                  <button
                    className={styles.pill_btn_primary}
                    disabled={busy || uploading}
                    onClick={() => file_ref.current?.click()}
                    type="button"
                  >
                    <Icon name="upload" size={15} />
                    <span>重新上传安装包</span>
                  </button>
                )}
              </div>
            </div>
            <p className={styles.detail_description}>{selected.description || "暂无插件说明。"}</p>
            {(category_label || tags.length > 0 || author || homepage) && (
              <div className={styles.detail_meta_pills}>
                {category_label && <span className={styles.pill_badge} data-tone="primary">{category_label}</span>}
                {detail_entry.market?.source === "shared" && <span className={styles.pill_badge} data-tone="subtle">平台共享</span>}
                {detail_entry.market?.source === "organization" && <span className={styles.pill_badge} data-tone="subtle">本组织私有</span>}
                {tags.map((tag) => (
                  <span className={styles.pill_badge} data-tone="muted" key={tag}>#{tag}</span>
                ))}
                {author && <span className={styles.pill_badge} data-tone="muted">作者：{author}</span>}
                {homepage && /^https?:\/\//i.test(homepage) && (
                  <a className={styles.homepage_link} href={homepage} rel="noreferrer" target="_blank">
                    主页 ↗
                  </a>
                )}
              </div>
            )}
          </header>

          {!selected.sha256 && (
            <div className={styles.retained_notice} role="status">
              <Icon name="info" size={16} />
              <p>当前未安装插件包；原有配置与运行数据保留在用户域。重新上传同名包或从企业市场安装后即可继续使用。</p>
            </div>
          )}

          {selected.sha256 && (
            <>
              <div aria-label="插件详情分区" className={styles.detail_tabs} ref={detail_tabs_ref} role="tablist">
                <span aria-hidden="true" className={styles.detail_tab_indicator} ref={detail_tabs_indicator_ref} />
                <button
                  aria-selected={detail_tab === "overview"}
                  className={styles.detail_tab}
                  data-detail-tab="overview"
                  onClick={() => setDetailTab("overview")}
                  role="tab"
                  type="button"
                >
                  概览
                </button>
                <button
                  aria-selected={detail_tab === "capabilities"}
                  className={styles.detail_tab}
                  data-detail-tab="capabilities"
                  onClick={() => setDetailTab("capabilities")}
                  role="tab"
                  type="button"
                >
                  技能与 MCP
                  {(selected.skills.length + selected.mcp.length) > 0 && (
                    <span className={styles.tab_count}>{selected.skills.length + selected.mcp.length}</span>
                  )}
                </button>
                <button
                  aria-selected={detail_tab === "settings"}
                  className={styles.detail_tab}
                  data-detail-tab="settings"
                  onClick={() => setDetailTab("settings")}
                  role="tab"
                  type="button"
                >
                  配置与文件
                  {selected_needs_setup && <span aria-label="存在待配置项" className={styles.tab_dot} />}
                </button>
              </div>

              <div className={styles.detail_panel_stage} ref={detail_panel_ref}>
              {detail_tab === "overview" && (
                <div className={styles.detail_sections}>
                  {/* 包内能力：技能（Antigravity Commands 风格）+ MCP 服务 + UI 表面 */}
                  <section className={styles.detail_block}>
                    <div className={styles.block_header}>
                      <button
                        aria-expanded={commands_open}
                        className={styles.collapse_trigger}
                        onClick={() => setCommandsOpen((open) => !open)}
                        type="button"
                      >
                        <h2 className={styles.block_title}>包内能力</h2>
                        <span className={styles.count_pill}>{selected.skills.length}</span>
                        <Icon
                          className={styles.collapse_chevron}
                          data-open={commands_open}
                          name="chevron-down"
                          size={15}
                        />
                      </button>
                    </div>

                    <GsapCollapse open={commands_open}>
                      <div className={styles.commands_list}>
                        {selected.skills.length === 0 ? (
                          <p className={styles.muted_copy}>未声明独立斜杠技能。</p>
                        ) : (
                          selected.skills.map((skill_name) => {
                            const info = plugin_skills.get(skill_name);
                            const desc = info?.description || "已注册插件技能，可在对话中通过技能指令触发。";
                            return (
                              <div className={styles.command_row} key={skill_name}>
                                <span className={styles.command_slug}>/{skill_name}</span>
                                <span className={styles.command_desc} title={desc}>{desc}</span>
                              </div>
                            );
                          })
                        )}
                      </div>
                    </GsapCollapse>

                    <div className={styles.mcp_inline_strip}>
                      <span className={styles.inline_strip_label}>MCP 服务</span>
                      <div className={styles.mcp_button_group}>
                        {selected.mcp.length === 0 ? (
                          <span className={styles.muted_copy}>无</span>
                        ) : (
                          selected.mcp.map((key) => (
                            <Button disabled={busy} key={key} onClick={() => void openMcp(key)} size="small">
                              {key}
                            </Button>
                          ))
                        )}
                      </div>
                    </div>

                    {ui_entries.length > 0 && (
                      <div className={styles.mcp_inline_strip}>
                        <span className={styles.inline_strip_label}>交互界面</span>
                        <div className={styles.mcp_button_group}>
                          {ui_entries.map((entry) => (
                            <span className={styles.ui_surface_chip} key={entry.id}>
                              {entry.kind === "app" ? "右侧工作台" : "消息卡片"} · {entry.title}
                            </span>
                          ))}
                        </div>
                      </div>
                    )}
                  </section>

                  {/* Antigravity Context Usage 风格：能力与就绪度概览条 */}
                  {selected_readiness && (
                    <section className={styles.detail_block}>
                      <div className={styles.usage_header}>
                        <h2 className={styles.block_title}>能力与就绪度</h2>
                        <span className={styles.usage_hint} data-tone={selected_readiness.tone}>
                          {selected_readiness.headline}
                        </span>
                      </div>
                      <div className={styles.usage_meter_label}>
                        <span>配置与组件状态</span>
                        <span>
                          {selected_readiness.total_count > 0
                            ? `${selected_readiness.ready_count} / ${selected_readiness.total_count} 项 (${selected_readiness.percent}%)`
                            : selected.enabled
                              ? "已就绪 (100%)"
                              : "已停用 (0%)"}
                        </span>
                      </div>
                      <div aria-hidden="true" className={styles.usage_track}>
                        <div
                          className={styles.usage_fill}
                          data-tone={selected_readiness.tone}
                          ref={usage_fill_ref}
                          style={{ width: `${selected_readiness.percent}%` }}
                        />
                      </div>
                      <div className={styles.usage_footer}>
                        <div className={styles.usage_legend}>
                          <span>
                            <i className={styles.legend_dot} data-kind="skill" />
                            技能 ({selected_readiness.skill_count})
                          </span>
                          <span>
                            <i className={styles.legend_dot} data-kind="mcp" />
                            MCP ({selected_readiness.mcp_count})
                          </span>
                          {selected_readiness.ui_count > 0 && (
                            <span>
                              <i className={styles.legend_dot} data-kind="ui" />
                              界面 ({selected_readiness.ui_count})
                            </span>
                          )}
                          {(selected_readiness.missing_config_count + selected_readiness.missing_software_count) > 0 && (
                            <span>
                              <i className={styles.legend_dot} data-kind="warning" />
                              待补齐 ({selected_readiness.missing_config_count + selected_readiness.missing_software_count})
                            </span>
                          )}
                        </div>
                        {selected_readiness.items.length > 0 && (
                          <button
                            aria-expanded={breakdown_open}
                            className={styles.breakdown_toggle}
                            onClick={() => setBreakdownOpen((open) => !open)}
                            type="button"
                          >
                            {breakdown_open ? "收起明细" : `查看 ${selected_readiness.items.length} 项明细`}
                          </button>
                        )}
                      </div>

                      {selected_readiness.items.length > 0 && (
                        <GsapCollapse open={breakdown_open}>
                          <ul className={styles.breakdown_list}>
                            {selected_readiness.items.map((item) => (
                              <li className={styles.breakdown_item} key={item.id}>
                                <span className={styles.breakdown_name}>
                                  <i className={styles.legend_dot} data-kind={item.status === "warning" ? "warning" : item.kind} />
                                  {item.label}
                                </span>
                                <span className={styles.breakdown_detail}>{item.detail}</span>
                              </li>
                            ))}
                          </ul>
                        </GsapCollapse>
                      )}
                    </section>
                  )}

                  {/* 若当前版本包含更新说明，展示更新摘要 */}
                  {release_notes && (
                    <section className={styles.detail_card}>
                      <div className={styles.detail_card_head}>
                        <h3>版本说明</h3>
                        {selected.version && <span className={styles.count_pill}>v{selected.version}</span>}
                      </div>
                      <p className={styles.release_notes_text}>{release_notes}</p>
                    </section>
                  )}

                  {/* 若该插件声明了平铺配置参数或外部软件路径，直接在概览下提供便捷配置区 */}
                  {selected_has_inline_fields && (
                    <div className={styles.inline_setup_zone}>
                      {renderConfigurationAndSoftwareFields(selected, true)}
                    </div>
                  )}

                  {/* 底部三列元信息栏（对齐 Antigravity 图 3） */}
                  <footer className={styles.detail_meta_footer}>
                    <div className={styles.meta_col}>
                      <span className={styles.meta_label}>来源</span>
                      <strong className={styles.meta_value}>{origin_label}</strong>
                    </div>
                    <div className={styles.meta_col}>
                      <span className={styles.meta_label}>版本</span>
                      <strong className={styles.meta_value}>{selected.version ?? "无当前版本"}</strong>
                    </div>
                    <div className={styles.meta_col}>
                      <span className={styles.meta_label}>管理</span>
                      <button
                        className={styles.meta_action_link}
                        onClick={() => setDetailTab("settings")}
                        type="button"
                      >
                        配置、文件与卸载 →
                      </button>
                    </div>
                  </footer>
                </div>
              )}

              {detail_tab === "capabilities" && (
                <div className={styles.detail_sections}>
                  <section className={styles.detail_card}>
                    <div className={styles.detail_card_head}>
                      <h3>技能列表</h3>
                      <span className={styles.count_pill}>{selected.skills.length}</span>
                    </div>
                    {selected.skills.length === 0 ? (
                      <p className={styles.muted_copy}>该插件未声明任何技能。</p>
                    ) : (
                      <div className={styles.skill_detail_list}>
                        {selected.skills.map((skill_name) => {
                          const info = plugin_skills.get(skill_name);
                          return (
                            <div className={styles.skill_detail_row} key={skill_name}>
                              <div className={styles.skill_detail_head}>
                                <strong className={styles.command_slug}>/{skill_name}</strong>
                                {info && (
                                  <span
                                    className={styles.pill_badge}
                                    data-tone={info.enabled && info.health === "ready" ? "primary" : "warning"}
                                  >
                                    {info.health === "ready" && info.enabled ? "可用" : info.health === "conflict" ? "冲突" : "未启用"}
                                  </span>
                                )}
                              </div>
                              <p className={styles.muted_copy}>
                                {info?.description || "已注册插件技能，可在对话中调用。"}
                              </p>
                            </div>
                          );
                        })}
                      </div>
                    )}
                  </section>

                  <section className={styles.detail_card}>
                    <div className={styles.detail_card_head}>
                      <h3>MCP 服务</h3>
                      <span className={styles.count_pill}>{selected.mcp.length}</span>
                    </div>
                    {selected.mcp.length === 0 ? (
                      <p className={styles.muted_copy}>该插件未声明 MCP 工具服务。</p>
                    ) : (
                      <div className={styles.mcp_button_group}>
                        {selected.mcp.map((key) => (
                          <Button disabled={busy} key={key} onClick={() => void openMcp(key)}>
                            {key}
                          </Button>
                        ))}
                      </div>
                    )}
                  </section>

                  {ui_entries.length > 0 && (
                    <section className={styles.detail_card}>
                      <div className={styles.detail_card_head}>
                        <h3>声明的 UI 入口</h3>
                        <span className={styles.count_pill}>{ui_entries.length}</span>
                      </div>
                      <div className={styles.skill_detail_list}>
                        {ui_entries.map((entry) => (
                          <div className={styles.skill_detail_row} key={entry.id}>
                            <div className={styles.skill_detail_head}>
                              <strong>{entry.title}</strong>
                              <span className={styles.pill_badge} data-tone="subtle">
                                {entry.kind === "app" ? "右侧工作台" : "消息卡片"}
                              </span>
                            </div>
                            <p className={styles.muted_copy}>
                              入口 ID：{entry.id}
                              {entry.capabilities.length > 0 ? ` · 能力：${entry.capabilities.join("、")}` : ""}
                            </p>
                          </div>
                        ))}
                      </div>
                    </section>
                  )}
                </div>
              )}

              {detail_tab === "settings" && (
                <div className={styles.detail_sections}>
                  <section className={styles.detail_card}>
                    <div className={styles.toggle_row}>
                      <div>
                        <h3>启用状态</h3>
                        <p className={styles.muted_copy}>关闭后将暂停该插件的技能、MCP 服务与工作台入口，配置数据保留。</p>
                      </div>
                      <label className={styles.toggle}>
                        <Checkbox
                          checked={selected.enabled}
                          disabled={busy}
                          onChange={(event) => void mutate(selected, { type: "set_enabled", enabled: event.target.checked })}
                        />
                        整体启用
                      </label>
                    </div>
                  </section>

                  {renderConfigurationAndSoftwareFields(selected, false)}

                  <section className={styles.detail_card}>
                    <div className={styles.detail_card_head}>
                      <h3>原生配置文件</h3>
                      {files.length > 0 && <span className={styles.count_pill}>{files.length}</span>}
                    </div>
                    <p className={styles.muted_copy}>按插件要求填写相对路径并上传原始文件，保留文件本身格式。</p>
                    {files.length > 0 && (
                      <ul className={styles.files}>
                        {files.map((file) => (
                          <li key={file.path}>
                            <code>{file.path}</code>
                            <span>{formatBytes(file.size_bytes)}</span>
                          </li>
                        ))}
                      </ul>
                    )}
                    <div className={styles.file_form}>
                      <input
                        aria-label="配置文件相对路径"
                        onChange={(event) => {
                          setFilePath(event.target.value);
                          props.onDirtyChange(true);
                        }}
                        placeholder="例如 settings/config.yaml"
                        value={file_path}
                      />
                      <div className={styles.file_picker}>
                        <Button disabled={busy} onClick={() => config_file_ref.current?.click()}>选择文件</Button>
                        <span title={file_value?.name}>{file_value?.name ?? "未选择文件"}</span>
                        <input
                          aria-label="选择原生配置文件"
                          hidden
                          onChange={(event) => {
                            setFileValue(event.target.files?.[0] ?? null);
                            props.onDirtyChange(true);
                          }}
                          ref={config_file_ref}
                          type="file"
                        />
                      </div>
                      <Button disabled={busy || !file_path.trim() || !file_value} onClick={() => void uploadConfig()}>
                        保存文件
                      </Button>
                    </div>
                  </section>

                  <section className={`${styles.detail_card} ${styles.danger_card}`}>
                    <h3>更新与卸载</h3>
                    <div className={styles.danger_actions_row}>
                      {market_plugins.some((item) => item.name === selected.name) ? (
                        <Button disabled={busy} onClick={() => void prepareMarket(selected.name, selected.sha256)}>
                          检查中心更新
                        </Button>
                      ) : (
                        <Button disabled={busy || uploading} onClick={() => file_ref.current?.click()}>
                          上传新版本
                        </Button>
                      )}
                    </div>
                    <p className={styles.muted_copy}>卸载默认保留插件配置与运行数据。项目中的产物始终保留。</p>
                    <label className={styles.danger_checkbox}>
                      <Checkbox checked={clear_data} onChange={(event) => setClearData(event.target.checked)} />
                      同时清除插件配置与运行数据
                    </label>
                    <Button
                      disabled={busy}
                      onClick={() =>
                        selected.sha256 &&
                        setOperation({
                          intent: { type: "uninstall", name: selected.name, sha256: selected.sha256, clear_data },
                          snapshot: null,
                        })
                      }
                      variant="danger"
                    >
                      卸载插件
                    </Button>
                  </section>
                </div>
              )}
              </div>
            </>
          )}
        </div>
      );
    }

    if (selected_market) {
      const market_entry: PluginCatalogEntry = {
        name: selected_market.name,
        display_name: selected_market.display_name,
        description: selected_market.description,
        installed: null,
        market: selected_market,
      };
      const latest_version = pluginLatestMarketVersion(market_entry, capabilities);
      const category_label = pluginCategoryLabel(market_entry);
      const tags = pluginTags(market_entry);
      const author = pluginAuthor(market_entry, capabilities);
      const homepage = pluginHomepage(market_entry, capabilities);
      const release_notes = pluginReleaseNotes(market_entry, capabilities);
      const ui_summary = latest_version?.ui_summary ?? null;
      const has_preview_capabilities = Boolean(
        latest_version && (
          latest_version.skills.length > 0
          || latest_version.mcp.length > 0
          || (ui_summary && (ui_summary.entries.length > 0 || ui_summary.app_count > 0 || ui_summary.card_count > 0))
        ),
      );
      return (
        <div className={styles.detail_container}>
          {mode === "settings" && (
            <nav aria-label="插件导航" className={styles.inline_breadcrumb} ref={breadcrumb_ref}>
              <button className={styles.breadcrumb_link} onClick={requestLeaveDetail} type="button">插件</button>
              <span aria-hidden="true" className={styles.breadcrumb_sep}>/</span>
              <span className={styles.breadcrumb_current}>{selected_market.name}</span>
            </nav>
          )}

          <header className={styles.detail_hero}>
            <div className={styles.detail_hero_row}>
              <div className={styles.detail_identity}>
                <PluginGlyph
                  client={client}
                  icon_sha={pluginIconSha(market_entry, capabilities)}
                  name={selected_market.display_name}
                  plugin_name={selected_market.name}
                  retry_tick={icon_retry_tick}
                  size="lg"
                  tone={pluginTone(selected_market.name)}
                />
                <div className={styles.detail_title_group}>
                  <h1 className={styles.detail_title}>{selected_market.display_name}</h1>
                  <span className={styles.detail_subtitle_id}>{selected_market.name}</span>
                </div>
              </div>
              <div className={styles.detail_hero_actions}>
                <Button
                  className={styles.install_primary_pill}
                  disabled={busy || !selected_market_compat?.compatible}
                  onClick={() => void prepareMarket(selected_market.name, null)}
                  title={selected_market_compat?.detail ?? undefined}
                  variant="primary"
                >
                  安装插件
                </Button>
              </div>
            </div>
            <p className={styles.detail_description}>{selected_market.description || "暂无插件说明。"}</p>
            {(category_label || selected_market.source || tags.length > 0 || author || homepage) && (
              <div className={styles.detail_meta_pills}>
                {category_label && <span className={styles.pill_badge} data-tone="primary">{category_label}</span>}
                {selected_market.source === "shared" && <span className={styles.pill_badge} data-tone="subtle">平台共享</span>}
                {selected_market.source === "organization" && <span className={styles.pill_badge} data-tone="subtle">本组织私有</span>}
                {tags.map((tag) => (
                  <span className={styles.pill_badge} data-tone="muted" key={tag}>#{tag}</span>
                ))}
                {author && <span className={styles.pill_badge} data-tone="muted">作者：{author}</span>}
                {homepage && /^https?:\/\//i.test(homepage) && (
                  <a className={styles.homepage_link} href={homepage} rel="noreferrer" target="_blank">
                    主页 ↗
                  </a>
                )}
              </div>
            )}
          </header>

          {selected_market_compat && !selected_market_compat.compatible && selected_market_compat.detail && (
            <p className={styles.error} role="alert">{selected_market_compat.detail}</p>
          )}

          <div className={styles.detail_sections}>
            {has_preview_capabilities && latest_version && (
              <section className={styles.detail_block}>
                <h2 className={styles.block_title}>包内能力预览</h2>
                {latest_version.skills.length > 0 && (
                  <div className={styles.commands_list}>
                    {latest_version.skills.map((skill) => (
                      <div className={styles.command_row} key={skill}>
                        <span className={styles.command_slug}>/{skill}</span>
                        <span className={styles.command_desc}>安装后可在会话中直接调用此技能</span>
                      </div>
                    ))}
                  </div>
                )}
                {latest_version.mcp.length > 0 && (
                  <div className={styles.mcp_inline_strip}>
                    <span className={styles.inline_strip_label}>MCP 服务</span>
                    <div className={styles.mcp_button_group}>
                      {latest_version.mcp.map((key) => (
                        <span className={styles.ui_surface_chip} key={key}>{key}</span>
                      ))}
                    </div>
                  </div>
                )}
                {ui_summary && (ui_summary.entries.length > 0 || ui_summary.app_count > 0 || ui_summary.card_count > 0) && (
                  <div className={styles.mcp_inline_strip}>
                    <span className={styles.inline_strip_label}>交互界面</span>
                    <div className={styles.mcp_button_group}>
                      {ui_summary.entries.length > 0 ? (
                        ui_summary.entries.map((entry) => (
                          <span className={styles.ui_surface_chip} key={entry.id}>
                            {entry.kind === "app" ? "右侧工作台" : "消息卡片"} · {entry.title}
                          </span>
                        ))
                      ) : (
                        <>
                          {ui_summary.app_count > 0 && <span className={styles.ui_surface_chip}>右侧工作台 ({ui_summary.app_count})</span>}
                          {ui_summary.card_count > 0 && <span className={styles.ui_surface_chip}>消息卡片 ({ui_summary.card_count})</span>}
                        </>
                      )}
                    </div>
                  </div>
                )}
              </section>
            )}

            {release_notes && (
              <section className={styles.detail_card}>
                <div className={styles.detail_card_head}>
                  <h3>版本说明</h3>
                  {latest_version && <span className={styles.count_pill}>v{latest_version.version}</span>}
                </div>
                <p className={styles.release_notes_text}>{release_notes}</p>
              </section>
            )}

            <section className={styles.detail_card}>
              <h3>可用版本与兼容性</h3>
              <p className={styles.muted_copy}>
                可用版本：{selected_market.versions.map((version) => version.version).join("、") || "暂无可用版本"}
              </p>
              {selected_market_compat && selected_market_compat.supported_platforms.length > 0 && (
                <p className={styles.muted_copy}>
                  支持平台：{selected_market_compat.supported_platforms.join("、")}
                </p>
              )}
            </section>

            <footer className={styles.detail_meta_footer}>
              <div className={styles.meta_col}>
                <span className={styles.meta_label}>来源</span>
                <strong className={styles.meta_value}>{pluginOriginLabel(market_entry)}</strong>
              </div>
              <div className={styles.meta_col}>
                <span className={styles.meta_label}>最新版本</span>
                <strong className={styles.meta_value}>{latest_version?.version ?? "—"}</strong>
              </div>
              <div className={styles.meta_col}>
                <span className={styles.meta_label}>安装包体积</span>
                <strong className={styles.meta_value}>
                  {latest_version ? formatBytes(latest_version.size_bytes) : "—"}
                </strong>
              </div>
            </footer>
          </div>
        </div>
      );
    }

    return null;
  }

  function renderCatalogView() {
    const sync_hint = center_available
      ? market_error
        ? null
        : market === null
          ? "正在同步企业插件市场…"
          : null
      : "当前为本地扩展模式，可上传 .zip / .tar.gz / .tgz 插件包进行安装。";

    const filter_groups: readonly ("来源" | "能力" | "状态")[] = ["来源", "能力", "状态"];
    const has_active_filter = active_filters.length > 0 || active_category !== null;

    return (
      <div className={styles.catalog}>
        <header className={styles.catalog_header}>
          <h1 className={styles.page_title}>插件</h1>
          <div className={styles.catalog_header_right}>
            <div aria-label="插件视图切换" className={styles.segmented_control} ref={segmented_ref} role="tablist">
              <span aria-hidden="true" className={styles.segment_indicator} ref={segmented_indicator_ref} />
              <button
                aria-selected={active_tab === "marketplace"}
                className={styles.segment_btn}
                data-catalog-tab="marketplace"
                onClick={() => setActiveTab("marketplace")}
                role="tab"
                type="button"
              >
                插件市场
              </button>
              <button
                aria-selected={active_tab === "installed"}
                className={styles.segment_btn}
                data-catalog-tab="installed"
                onClick={() => setActiveTab("installed")}
                role="tab"
                type="button"
              >
                已安装
                {installed_count > 0 && <span className={styles.segment_count}>{installed_count}</span>}
              </button>
            </div>
            <div className={styles.header_tools}>
              <button
                className={styles.header_ghost_btn}
                disabled={!client || uploading || busy}
                onClick={() => file_ref.current?.click()}
                type="button"
              >
                <Icon name="upload" size={14} />
                <span>{uploading ? "检查插件包…" : "上传插件"}</span>
              </button>
              <button
                aria-label="刷新插件列表"
                className={styles.header_icon_btn}
                disabled={!client || uploading || busy}
                onClick={() => void refreshAll()}
                title="刷新"
                type="button"
              >
                <Icon name="refresh" size={15} />
              </button>
            </div>
          </div>
        </header>

        {/* Pill 搜索栏 + 内嵌筛选 Chip + 右侧圆形筛选器 */}
        <div className={styles.search_row}>
          <div className={styles.search_pill} ref={search_pill_ref}>
            <Icon className={styles.search_icon} name="search" size={16} />
            {active_category && (
              <span className={styles.filter_chip} data-filter-chip={`category:${active_category}`}>
                <span>{PLUGIN_CATEGORY_LABELS[active_category]}</span>
                <button
                  aria-label={`移除筛选 ${PLUGIN_CATEGORY_LABELS[active_category]}`}
                  className={styles.filter_chip_remove}
                  onClick={() => setActiveCategory(null)}
                  type="button"
                >
                  <Icon name="x" size={12} />
                </button>
              </span>
            )}
            {active_filters.map((key) => {
              const option = filter_options.find((item) => item.key === key);
              if (!option) return null;
              return (
                <span className={styles.filter_chip} data-filter-chip={key} key={key}>
                  <span>{option.label}</span>
                  <button
                    aria-label={`移除筛选 ${option.label}`}
                    className={styles.filter_chip_remove}
                    onClick={() => toggleFilter(key)}
                    type="button"
                  >
                    <Icon name="x" size={12} />
                  </button>
                </span>
              );
            })}
            <input
              aria-label="搜索插件"
              className={styles.search_input}
              onChange={(event) => setSearch(event.target.value)}
              placeholder={has_active_filter ? "继续输入关键词筛选…" : "搜索插件…"}
              type="search"
              value={search}
            />
            {is_filtering && (
              <button
                aria-label="清空搜索和筛选"
                className={styles.search_clear_btn}
                onClick={clearSearchAndFilters}
                type="button"
              >
                <Icon name="x" size={14} />
              </button>
            )}
          </div>

          <DropdownMenu>
            <DropdownMenuTrigger
              aria-label="筛选插件"
              className={styles.filter_circle_btn}
              data-active={has_active_filter}
              iconOnly
              title="按分类、来源、能力或状态筛选"
              variant="text"
            >
              <Icon name="filter" size={16} />
            </DropdownMenuTrigger>
            <DropdownMenuContent align="end" aria-label="插件筛选条件" className={styles.filter_menu}>
              {category_options.length > 0 && (
                <div className={styles.filter_group}>
                  <div className={styles.filter_group_label}>分类</div>
                  {category_options.map((option) => {
                    const selected_category = active_category === option.key;
                    return (
                      <DropdownMenuItem
                        className={styles.filter_menu_item}
                        keep_open
                        key={option.key}
                        onSelect={() => setActiveCategory((current) => (current === option.key ? null : option.key))}
                      >
                        <span className={styles.filter_check}>
                          {selected_category && <Icon name="check" size={14} />}
                        </span>
                        <span className={styles.filter_label}>{option.label}</span>
                        <span className={styles.filter_count}>{option.count}</span>
                      </DropdownMenuItem>
                    );
                  })}
                </div>
              )}
              {filter_groups.map((group) => {
                const group_items = filter_options.filter((item) => item.group === group);
                return (
                  <div className={styles.filter_group} key={group}>
                    <div className={styles.filter_group_label}>{group}</div>
                    {group_items.map((option) => {
                      const selected_filter = active_filters.includes(option.key);
                      return (
                        <DropdownMenuItem
                          className={styles.filter_menu_item}
                          keep_open
                          key={option.key}
                          onSelect={() => toggleFilter(option.key)}
                        >
                          <span className={styles.filter_check}>
                            {selected_filter && <Icon name="check" size={14} />}
                          </span>
                          <span className={styles.filter_label}>{option.label}</span>
                          <span className={styles.filter_count}>{option.count}</span>
                        </DropdownMenuItem>
                      );
                    })}
                  </div>
                );
              })}
              {has_active_filter && (
                <div className={styles.filter_footer}>
                  <DropdownMenuItem onSelect={() => { setActiveFilters([]); setActiveCategory(null); }}>
                    清除全部筛选
                  </DropdownMenuItem>
                </div>
              )}
            </DropdownMenuContent>
          </DropdownMenu>
        </div>

        {/* 轻量提示行 */}
        {sync_hint && (
          <p className={styles.sync_hint} role={market === null && center_available ? "status" : undefined}>
            <Icon name="info" size={14} />
            <span>{sync_hint}</span>
          </p>
        )}
        {center_available && market_error && (
          <div className={styles.inline_error} role="alert">
            <span>企业插件暂不可读取，以下仅显示已知插件。</span>
            <Button onClick={() => void loadMarket()} size="small">重试</Button>
          </div>
        )}

        {/* Featured Hero Banner */}
        <div className={styles.catalog_body_stage} ref={catalog_body_ref}>
        {renderHeroBanner()}

        {/* 搜索/筛选扁平结果流 vs 分组货架 */}
        {is_filtering ? (
          <section className={styles.shelf_section}>
            <p className={styles.filter_summary}>
              {visible_entries.length > 0
                ? `共找到 ${visible_entries.length} 个匹配插件`
                : "没有匹配的插件。"}
            </p>
            {visible_entries.length > 0 ? (
              <div className={styles.plugin_grid}>{visible_entries.map(renderPluginRow)}</div>
            ) : (
              <div className={styles.empty_state}>
                <button className={styles.pill_btn_secondary} onClick={clearSearchAndFilters} type="button">
                  清空搜索与筛选
                </button>
              </div>
            )}
          </section>
        ) : shelves.length > 0 ? (
          <div className={styles.shelves_stack}>
            {shelves.map((shelf) => (
              <section className={styles.shelf_section} key={shelf.id}>
                <header className={styles.shelf_heading}>
                  <h2>{shelf.title}</h2>
                  <p>{shelf.subtitle}</p>
                </header>
                <div className={styles.plugin_grid}>{shelf.entries.map(renderPluginRow)}</div>
              </section>
            ))}
          </div>
        ) : (
          <div className={styles.empty_state}>
            <p className={styles.empty_copy}>
              {active_tab === "installed" ? "暂未安装任何插件。" : "暂无插件，可上传本地插件包。"}
            </p>
            <div className={styles.empty_actions}>
              {active_tab === "installed" && catalog_entries.length > 0 && (
                <button className={styles.pill_btn_primary} onClick={() => setActiveTab("marketplace")} type="button">
                  前往插件市场
                </button>
              )}
              <button
                className={styles.pill_btn_secondary}
                disabled={!client || uploading || busy}
                onClick={() => file_ref.current?.click()}
                type="button"
              >
                <Icon name="upload" size={14} />
                <span>上传本地插件包</span>
              </button>
            </div>
          </div>
        )}

        {/* 近期操作记录 */}
        {all_operations.length > 0 && (
          <section className={styles.operations_section}>
            <header className={styles.operations_heading}>
              <h3>近期操作</h3>
              <span className={styles.count_pill}>{all_operations.length}</span>
            </header>
            <div className={styles.operation_list}>
              {all_operations.map(({ snapshot: item, label }) => {
                const percent = pluginOperationPercent(item);
                const active = isActivePluginOperation(item);
                return (
                  <div className={styles.operation_row} key={item.key}>
                    <span>
                      {pluginOperationActionLabel(item.kind)} · {pluginOperationPhaseLabel(item)}
                      {active && percent !== null ? ` (${percent}%)` : ""} · {label}
                    </span>
                    <Button onClick={() => setOperation({ intent: null, snapshot: item })} size="small">
                      查看
                    </Button>
                  </div>
                );
              })}
            </div>
          </section>
        )}
        </div>
      </div>
    );
  }

  const page_body = (
    <div className={styles.page}>
      <input
        accept=".zip,.gz,.tgz"
        aria-label="选择插件包"
        hidden
        onChange={(event) => {
          const file = event.target.files?.[0];
          if (file) void inspect(file);
        }}
        ref={file_ref}
        type="file"
      />
      {error && <p className={styles.error} role="alert">{error}</p>}
      {cleanup_blocked && (
        <p className={styles.warning_banner} role="status">
          插件目录存在待清理记录，应用会自动重试，不影响其他插件操作。
        </p>
      )}
      {active_operations.length > 0 && (
        <section aria-label="后台进行中的插件操作" className={styles.active_operations}>
          <header className={styles.active_operations_header}>
            <strong>后台进行中（{active_operations.length}）</strong>
            <small>可继续使用其他功能，完成后会自动通知。</small>
          </header>
          <div className={styles.active_operations_list}>
            {active_operations.map(({ snapshot: item, label }) => {
              const percent = pluginOperationPercent(item);
              const download_complete = item.phase === "preparing" && item.received_bytes != null
                && item.total_bytes != null && item.received_bytes >= item.total_bytes;
              const cancelling = cancelling_keys.has(item.key);
              return (
                <div className={styles.active_operation_row} key={item.key}>
                  <div className={styles.active_operation_info}>
                    <div className={styles.active_operation_title}>
                      <span>{pluginOperationActionLabel(item.kind)} · {label}</span>
                      <small>
                        {pluginOperationPhaseLabel(item)}
                        {percent !== null && !download_complete ? ` · ${percent}%` : ""}
                      </small>
                    </div>
                    {item.received_bytes != null && (
                      download_complete
                        ? <progress aria-label={`正在处理 ${label}`} />
                        : <progress aria-label={`正在传输 ${label}`} max={item.total_bytes || 1} value={item.received_bytes} />
                    )}
                    {item.received_bytes != null && (
                      <small className={styles.active_operation_bytes}>
                        {download_complete
                          ? `已传输 ${formatBytes(item.received_bytes)}，正在校验并解包`
                          : `${formatBytes(item.received_bytes)} / ${item.total_bytes ? formatBytes(item.total_bytes) : "总量未知"}${percent !== null ? ` · ${percent}%` : ""}`}
                      </small>
                    )}
                  </div>
                  <div className={styles.active_operation_actions}>
                    <Button onClick={() => setOperation({ intent: null, snapshot: item })} size="small">查看详情</Button>
                    <Button disabled={cancelling} onClick={() => void cancelBackground(item.key)} size="small">
                      {cancelling ? "取消中…" : "取消"}
                    </Button>
                  </div>
                </div>
              );
            })}
          </div>
        </section>
      )}
      <div className={styles.view_stage} ref={view_stage_ref}>
        {in_detail ? renderDetailView() : renderCatalogView()}
      </div>
    </div>
  );

  return (
    <>
      {mode === "workspace" ? (
        <section aria-label="插件管理" className={styles.workspace_page}>
          <div
            className={styles.workspace_topbar}
            data-has-breadcrumb={in_detail}
            data-sidebar-open={props.sidebar_open !== false}
            data-tauri-drag-region="deep"
          >
            {props.sidebar_open === false && props.on_toggle_sidebar && (
              <InlineIconButton icon="sidebar-left" label="展开侧栏" onClick={props.on_toggle_sidebar} />
            )}
            {in_detail && (
              <nav aria-label="插件导航" className={styles.breadcrumb} ref={breadcrumb_ref}>
                <button className={styles.breadcrumb_link} onClick={requestLeaveDetail} type="button">插件</button>
                <span aria-hidden="true" className={styles.breadcrumb_sep}>/</span>
                <span className={styles.breadcrumb_current}>{selected?.name ?? selected_market?.name}</span>
              </nav>
            )}
          </div>
          <div className={styles.workspace_scroller}>
            <div className={styles.workspace_inner} ref={page_root_ref}>{page_body}</div>
          </div>
        </section>
      ) : (
        <div className={styles.settings_shell}>
          <div className={styles.settings_scroller}>
            <div className={styles.workspace_inner} ref={page_root_ref}>{page_body}</div>
          </div>
        </div>
      )}

      <PresenceBoundary exit_duration_ms={180} present={Boolean(client && operation)}>
        {client && operation && (
          <PluginOperationDialog
            auto_begin={operation.auto_begin}
            client={client}
            initial_snapshot={operation.snapshot}
            intent={operation.intent}
            key={
              operation.snapshot?.key
              ?? (operation.intent?.type === "install"
                ? operation.intent.packages.map((item) => item.sha256).join(":")
                : operation.intent?.name ?? "operation")
            }
            on_close={() => {
              setOperation(null);
              void reload(client);
            }}
            on_complete={() => {
              show_message("插件操作已完成。");
              void reload(client);
            }}
            on_retry={operation.intent ? () => void retryOperation(operation) : undefined}
            operations_store={operations_store}
          />
        )}
      </PresenceBoundary>

      <PresenceBoundary present={pending_leave_detail}>
        {pending_leave_detail && (
          <SessionActionDialog
            confirm_label="返回插件列表"
            is_danger
            is_pending={false}
            on_cancel={() => setPendingLeaveDetail(false)}
            on_confirm={leaveDetailNow}
            title="放弃未保存的修改？"
          >
            <p>当前插件配置或文件表单尚未保存，返回后这些修改将丢失。</p>
          </SessionActionDialog>
        )}
      </PresenceBoundary>
    </>
  );
});

function message(error: unknown): string {
  return error instanceof Error ? error.message : "插件操作失败，请重试。";
}

const MAX_PLUGIN_ICON_CACHE = 128;
const plugin_icon_url_cache = new Map<string, string>();
const plugin_icon_inflight = new Map<string, Promise<string | null>>();

function loadPluginIconUrl(
  client: RuntimeClient,
  plugin_name: string,
  icon_sha: string | null,
  installed_sha: string | null,
): Promise<string | null> {
  const key = `${client.instance_id ?? "local"}:${plugin_name}:${icon_sha ?? `local:${installed_sha ?? ""}`}`;
  const cached = plugin_icon_url_cache.get(key);
  if (cached) {
    return Promise.resolve(cached);
  }
  const existing = plugin_icon_inflight.get(key);
  if (existing) return existing;
  if (typeof client.fetchPluginIconBlob !== "function" || typeof URL.createObjectURL !== "function") {
    return Promise.resolve(null);
  }
  const pending = client
    .fetchPluginIconBlob(plugin_name, icon_sha ? { sha: icon_sha } : undefined)
    .then((blob) => {
      if (!blob || blob.size === 0) return null;
      const object_url = URL.createObjectURL(blob);
      if (plugin_icon_url_cache.size >= MAX_PLUGIN_ICON_CACHE) {
        const oldest_key = plugin_icon_url_cache.keys().next().value;
        if (oldest_key) {
          const oldest_url = plugin_icon_url_cache.get(oldest_key);
          if (oldest_url) URL.revokeObjectURL(oldest_url);
          plugin_icon_url_cache.delete(oldest_key);
        }
      }
      plugin_icon_url_cache.set(key, object_url);
      return object_url;
    })
    .catch(() => null)
    .finally(() => {
      plugin_icon_inflight.delete(key);
    });
  plugin_icon_inflight.set(key, pending);
  return pending;
}

function PluginGlyph(
  props: Readonly<{
    name: string;
    tone: number;
    size: "sm" | "md" | "lg";
    client?: RuntimeClient | null;
    plugin_name?: string;
    icon_sha?: string | null;
    installed_sha?: string | null;
    has_local_icon?: boolean;
    retry_tick?: number;
  }>,
) {
  const should_fetch = Boolean(
    props.client && props.plugin_name && (props.icon_sha || props.has_local_icon) && typeof props.client.fetchPluginIconBlob === "function",
  );
  const cache_key = should_fetch
    ? `${props.client!.instance_id ?? "local"}:${props.plugin_name}:${props.icon_sha ?? `local:${props.installed_sha ?? ""}`}`
    : null;
  const [icon_url, setIconUrl] = useState<string | null>(() => (cache_key ? plugin_icon_url_cache.get(cache_key) ?? null : null));
  const [failed, setFailed] = useState(false);

  useEffect(() => {
    setFailed(false);
    if (!should_fetch || !props.client || !props.plugin_name) {
      setIconUrl(null);
      return;
    }
    const cached = cache_key ? plugin_icon_url_cache.get(cache_key) : undefined;
    if (cached) {
      setIconUrl(cached);
      return;
    }
    let active = true;
    void loadPluginIconUrl(props.client, props.plugin_name, props.icon_sha ?? null, props.installed_sha ?? null).then((url) => {
      if (active) setIconUrl(url);
    });
    return () => {
      active = false;
    };
  }, [cache_key, should_fetch, props.client, props.plugin_name, props.icon_sha, props.installed_sha, props.retry_tick]);

  const show_image = Boolean(icon_url && !failed);
  const initial = Array.from(props.name.trim())[0]?.toLocaleUpperCase();
  return (
    <span
      aria-hidden="true"
      className={styles.plugin_glyph}
      data-has-image={show_image ? "true" : undefined}
      data-size={props.size}
      data-tone={props.tone}
    >
      {show_image ? (
        <img alt="" className={styles.plugin_glyph_img} onError={() => setFailed(true)} src={icon_url!} />
      ) : (
        initial ?? <Icon name="plugin" size={props.size === "lg" ? 24 : 18} />
      )}
    </span>
  );
}
