import type {
  InstalledPluginSnapshot,
  PluginCategory,
  PluginMarketEntry,
  PluginMarketSource,
  PluginMarketVersion,
  PluginPlatform,
  RuntimeHostCapabilities,
  SkillSummarySnapshot,
} from "@ez-assistant/protocol";

export const PLUGIN_CATEGORY_LABELS: Readonly<Record<PluginCategory, string>> = {
  productivity: "效率工具",
  development: "研发工程",
  data: "数据分析",
  design: "设计创意",
  marketing: "营销增长",
  operations: "运营电商",
  communication: "沟通协作",
  other: "其他",
};

export const PLUGIN_CATEGORY_SHELVES: Readonly<Record<PluginCategory, Readonly<{ title: string; subtitle: string }>>> = {
  productivity: {
    title: "效率工具",
    subtitle: "文档处理、方案报价、知识检索与日常办公效率扩展。",
  },
  development: {
    title: "研发工程",
    subtitle: "代码辅助、工程构建、接口联调与研发自动化工具。",
  },
  data: {
    title: "数据分析",
    subtitle: "报表统计、SQL 查询、指标分析与数据可视化能力。",
  },
  design: {
    title: "设计创意",
    subtitle: "CAD 绘图、三维预览、视觉设计与创意工作台。",
  },
  marketing: {
    title: "营销增长",
    subtitle: "市场洞察、内容创作、社媒投放与获客增长扩展。",
  },
  operations: {
    title: "运营电商",
    subtitle: "流程协同、商品运营、履约监控与企业日常运营工具。",
  },
  communication: {
    title: "沟通协作",
    subtitle: "外部渠道接待、团队消息协同与通知触达扩展。",
  },
  other: {
    title: "更多插件",
    subtitle: "探索更多专业领域与自定义工作流扩展。",
  },
};

const CATEGORY_SHELF_ORDER: readonly PluginCategory[] = [
  "productivity",
  "development",
  "data",
  "design",
  "marketing",
  "operations",
  "communication",
  "other",
];

export type PluginCatalogTab = "marketplace" | "installed";

export type PluginFilterKey =
  | "origin_center"
  | "origin_upload"
  | "has_ui"
  | "has_mcp"
  | "has_skills"
  | "needs_attention";

export type PluginCatalogEntry = Readonly<{
  name: string;
  display_name: string;
  description: string;
  installed: InstalledPluginSnapshot | null;
  market: PluginMarketEntry | null;
}>;

export type PluginMarketCompatibility = Readonly<{
  compatible: boolean;
  reason: string | null;
  detail: string | null;
  supported_platforms: readonly string[];
}>;

export type PluginFilterOption = Readonly<{
  key: PluginFilterKey;
  label: string;
  group: "来源" | "能力" | "状态";
  count: number;
}>;

export type PluginShelf = Readonly<{
  id: string;
  title: string;
  subtitle: string;
  entries: readonly PluginCatalogEntry[];
}>;

export type PluginReadinessBreakdownItem = Readonly<{
  id: string;
  kind: "skill" | "mcp" | "ui" | "config" | "software";
  label: string;
  status: "ready" | "warning" | "disabled";
  detail: string;
}>;

export type PluginReadinessSummary = Readonly<{
  percent: number;
  ready_count: number;
  total_count: number;
  tone: "primary" | "warning" | "danger";
  headline: string;
  skill_count: number;
  mcp_count: number;
  ui_count: number;
  missing_config_count: number;
  missing_software_count: number;
  items: readonly PluginReadinessBreakdownItem[];
}>;

const FILTER_DEFINITIONS: readonly Omit<PluginFilterOption, "count">[] = [
  { key: "origin_center", label: "企业市场", group: "来源" },
  { key: "origin_upload", label: "本地上传", group: "来源" },
  { key: "has_ui", label: "含工作台", group: "能力" },
  { key: "has_mcp", label: "含 MCP", group: "能力" },
  { key: "has_skills", label: "含技能", group: "能力" },
  { key: "needs_attention", label: "待配置 / 有更新", group: "状态" },
];

export function formatBytes(value: number): string {
  return value >= 1024 ** 2 ? `${(value / 1024 ** 2).toFixed(1)} MiB` : `${Math.round(value / 1024)} KiB`;
}

export function normalizeHostPlatform(capabilities: RuntimeHostCapabilities | null): PluginPlatform | null {
  const os = capabilities?.platform;
  const raw_arch = capabilities?.architecture;
  if (!os || !raw_arch) return null;
  const arch = raw_arch === "x86_64" ? "x64" : raw_arch === "aarch64" ? "arm64" : raw_arch;
  return { os, arch };
}

export function formatPlatform(platform: PluginPlatform): string {
  const os = platform.os === "macos" ? "macOS" : platform.os === "windows" ? "Windows" : platform.os === "linux" ? "Linux" : platform.os;
  return `${os} (${platform.arch})`;
}

export function versionSupportsPlatform(version: PluginMarketVersion, host: PluginPlatform): boolean {
  return !version.platforms || version.platforms.length === 0
    || version.platforms.some((item) => item.os === host.os && item.arch === host.arch);
}

export function versionSupportsHost(version: PluginMarketVersion, runtime_version: string | undefined): boolean {
  return !runtime_version || !version.min_host_version || !isNewerVersion(version.min_host_version, runtime_version);
}

export function latestCompatibleVersion(
  entry: PluginMarketEntry,
  capabilities: RuntimeHostCapabilities | null,
): PluginMarketVersion | null {
  const host = normalizeHostPlatform(capabilities);
  return entry.versions.find((version) =>
    (!host || versionSupportsPlatform(version, host)) && versionSupportsHost(version, capabilities?.runtime_version),
  ) ?? null;
}

export function marketCompatibility(
  entry: PluginMarketEntry,
  capabilities: RuntimeHostCapabilities | null,
): PluginMarketCompatibility {
  const seen = new Set<string>();
  const supported_platforms: string[] = [];
  for (const version of entry.versions) {
    for (const platform of version.platforms ?? []) {
      const key = `${platform.os}/${platform.arch}`;
      if (!seen.has(key)) {
        seen.add(key);
        supported_platforms.push(formatPlatform(platform));
      }
    }
  }
  if (entry.versions.length === 0) {
    return { compatible: false, reason: "暂无可用版本", detail: "该插件暂无可用版本。", supported_platforms };
  }
  const host = normalizeHostPlatform(capabilities);
  const platform_matches = host ? entry.versions.filter((version) => versionSupportsPlatform(version, host)) : entry.versions;
  if (host && platform_matches.length === 0) {
    const list = supported_platforms.length > 0 ? `（仅支持：${supported_platforms.join("、")}）` : "";
    return {
      compatible: false,
      reason: "当前平台暂不支持",
      detail: `当前平台（${formatPlatform(host)}）暂不支持该插件${list}。`,
      supported_platforms,
    };
  }
  const host_matches = platform_matches.filter((version) => versionSupportsHost(version, capabilities?.runtime_version));
  if (capabilities?.runtime_version && host_matches.length === 0) {
    const required = platform_matches
      .map((version) => version.min_host_version)
      .filter((value): value is string => Boolean(value))
      .sort((a, b) => (isNewerVersion(a, b) ? 1 : isNewerVersion(b, a) ? -1 : 0))[0];
    return {
      compatible: false,
      reason: "需要升级客户端",
      detail: required
        ? `当前客户端版本（${capabilities.runtime_version}）低于该插件要求的最低版本（${required}），请先升级客户端。`
        : "当前客户端版本不满足该插件要求，请先升级客户端。",
      supported_platforms,
    };
  }
  return { compatible: true, reason: null, detail: null, supported_platforms };
}

export function isNewerVersion(candidate: string, installed: string): boolean {
  const next = candidate.split(".").map(Number);
  const current = installed.split(".").map(Number);
  if (next.length !== 3 || current.length !== 3 || [...next, ...current].some((part) => !Number.isSafeInteger(part))) {
    return false;
  }
  for (let index = 0; index < 3; index++) {
    if (next[index] !== current[index]) return next[index]! > current[index]!;
  }
  return false;
}

export function pluginTone(name: string): number {
  return Array.from(name).reduce((value, character) => value + (character.codePointAt(0) ?? 0), 0) % 8;
}

export function pluginFaultSummary(plugin: InstalledPluginSnapshot): string {
  if (!plugin.sha256) return "能力不可用：插件包未安装";
  if (plugin.package_state !== "available") return "能力不可用：插件包异常";
  if (!plugin.enabled) return "能力不可用：插件已停用";
  const missing_parameters = plugin.configuration.filter((field) => field.required && !field.is_set).length;
  const missing_software = plugin.external_software.filter((field) => !field.is_set).length;
  const faults = [
    missing_parameters && `缺少 ${missing_parameters} 项必要参数`,
    missing_software && `缺少 ${missing_software} 项外部软件路径`,
  ].filter(Boolean);
  return faults.length ? `能力待处理：${faults.join("、")}` : "已安装；能力可用性在会话中核对";
}

export function pluginCatalogStatus(plugin: InstalledPluginSnapshot): string {
  if (!plugin.sha256) return "已卸载，保留数据";
  if (plugin.package_state !== "available") return "包异常";
  if (!plugin.enabled) return "已停用";
  const fault = pluginFaultSummary(plugin);
  return fault.startsWith("能力待处理") ? fault : "已启用";
}

export function pluginLatestMarketVersion(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): PluginMarketVersion | null {
  if (!entry.market) return null;
  return latestCompatibleVersion(entry.market, capabilities) ?? entry.market.versions[0] ?? null;
}

export function pluginHasUpdate(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): PluginMarketVersion | null {
  const installed = entry.installed;
  if (!installed?.sha256 || !installed.version || !entry.market) return null;
  const latest = latestCompatibleVersion(entry.market, capabilities);
  if (!latest || latest.sha256 === installed.sha256) return null;
  return isNewerVersion(latest.version, installed.version) ? latest : null;
}

export function pluginMissingConfigCount(plugin: InstalledPluginSnapshot): number {
  return plugin.configuration.filter((field) => field.required && !field.is_set).length;
}

export function pluginMissingSoftwareCount(plugin: InstalledPluginSnapshot): number {
  return plugin.external_software.filter((field) => !field.is_set).length;
}

export function pluginNeedsAttention(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): boolean {
  if (pluginHasUpdate(entry, capabilities)) return true;
  const installed = entry.installed;
  if (!installed) return false;
  if (!installed.sha256) return true;
  if (installed.package_state !== "available") return true;
  if (!installed.enabled) return false;
  return pluginMissingConfigCount(installed) > 0 || pluginMissingSoftwareCount(installed) > 0;
}

export function pluginCategory(entry: PluginCatalogEntry): PluginCategory | null {
  return entry.market?.category ?? entry.installed?.category ?? null;
}

export function pluginCategoryLabel(entry: PluginCatalogEntry): string | null {
  const category = pluginCategory(entry);
  return category ? PLUGIN_CATEGORY_LABELS[category] ?? category : null;
}

export function pluginTags(entry: PluginCatalogEntry): readonly string[] {
  if (entry.market?.tags && entry.market.tags.length > 0) return entry.market.tags;
  return entry.installed?.tags ?? [];
}

export function pluginIconSha(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): string | null {
  return entry.market?.icon_sha256 ?? pluginLatestMarketVersion(entry, capabilities)?.icon_sha256 ?? null;
}

export function pluginHasLocalIcon(entry: PluginCatalogEntry): boolean {
  return Boolean(entry.installed?.sha256 && entry.installed?.icon_path);
}

export function pluginMarketSource(entry: PluginCatalogEntry): PluginMarketSource | null {
  return entry.market?.source ?? null;
}

export function pluginOriginLabel(entry: PluginCatalogEntry): string {
  if (entry.market?.source === "shared") return "平台共享";
  if (entry.market?.source === "organization") return "本组织私有";
  if (entry.installed?.origin.type === "center") return "企业中心";
  if (entry.installed?.origin.type === "upload") return "本地上传";
  return "企业中心";
}

export function pluginAuthor(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): string | null {
  return entry.installed?.author ?? pluginLatestMarketVersion(entry, capabilities)?.author ?? null;
}

export function pluginHomepage(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): string | null {
  return entry.installed?.homepage ?? pluginLatestMarketVersion(entry, capabilities)?.homepage ?? null;
}

export function pluginReleaseNotes(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): string | null {
  return pluginLatestMarketVersion(entry, capabilities)?.release_notes ?? entry.installed?.release_notes ?? null;
}

export function pluginHasUi(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null = null,
): boolean {
  if (entry.installed?.ui && entry.installed.ui.entries.length > 0) return true;
  const ui_summary = pluginLatestMarketVersion(entry, capabilities)?.ui_summary;
  return Boolean(ui_summary && (ui_summary.app_count > 0 || ui_summary.card_count > 0 || ui_summary.entries.length > 0));
}

export function pluginHasWorkbench(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null = null,
): boolean {
  if (entry.installed?.ui?.entries.some((item) => item.kind === "app")) return true;
  const ui_summary = pluginLatestMarketVersion(entry, capabilities)?.ui_summary;
  return Boolean(ui_summary && (ui_summary.app_count > 0 || ui_summary.entries.some((item) => item.kind === "app")));
}

export function pluginSkillNames(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): readonly string[] {
  if (entry.installed?.sha256) return entry.installed.skills;
  return pluginLatestMarketVersion(entry, capabilities)?.skills ?? [];
}

export function pluginMcpNames(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): readonly string[] {
  if (entry.installed?.sha256) return entry.installed.mcp;
  return pluginLatestMarketVersion(entry, capabilities)?.mcp ?? [];
}

export function pluginRowSummary(
  entry: PluginCatalogEntry,
  capabilities: RuntimeHostCapabilities | null,
): string {
  const installed = entry.installed;
  const compat = entry.market ? marketCompatibility(entry.market, capabilities) : null;
  if (installed) {
    if (!installed.sha256) {
      return entry.description ? `已卸载，保留数据 · ${entry.description}` : "已卸载，保留数据";
    }
    if (installed.package_state !== "available") {
      return entry.description ? `包异常 · ${entry.description}` : "包异常";
    }
    const fault = pluginFaultSummary(installed);
    if (installed.enabled && fault.startsWith("能力待处理")) {
      return fault;
    }
    if (entry.description) return entry.description;
    return pluginCatalogStatus(installed);
  }
  if (compat && !compat.compatible && compat.reason) {
    return `${compat.reason}${entry.description ? ` · ${entry.description}` : ""}`;
  }
  return entry.description || entry.name;
}

export function matchesPluginFilter(
  entry: PluginCatalogEntry,
  filter: PluginFilterKey,
  capabilities: RuntimeHostCapabilities | null,
): boolean {
  switch (filter) {
    case "origin_center":
      return Boolean(entry.market || entry.installed?.origin.type === "center");
    case "origin_upload":
      return entry.installed?.origin.type === "upload";
    case "has_ui":
      return pluginHasUi(entry, capabilities);
    case "has_mcp":
      return pluginMcpNames(entry, capabilities).length > 0;
    case "has_skills":
      return pluginSkillNames(entry, capabilities).length > 0;
    case "needs_attention":
      return pluginNeedsAttention(entry, capabilities);
  }
}

export function buildPluginFilterOptions(
  entries: readonly PluginCatalogEntry[],
  capabilities: RuntimeHostCapabilities | null,
): readonly PluginFilterOption[] {
  return FILTER_DEFINITIONS.map((item) => ({
    ...item,
    count: entries.filter((entry) => matchesPluginFilter(entry, item.key, capabilities)).length,
  }));
}

export function filterCatalogEntries(
  entries: readonly PluginCatalogEntry[],
  options: Readonly<{
    tab: PluginCatalogTab;
    query: string;
    filters: readonly PluginFilterKey[];
    category?: PluginCategory | null;
    capabilities: RuntimeHostCapabilities | null;
  }>,
): readonly PluginCatalogEntry[] {
  const normalized_query = options.query.trim().toLocaleLowerCase();
  return entries.filter((entry) => {
    if (options.tab === "installed" && !entry.installed) return false;
    if (options.category && pluginCategory(entry) !== options.category) return false;
    if (normalized_query) {
      const skills = pluginSkillNames(entry, options.capabilities).join(" ");
      const mcp = pluginMcpNames(entry, options.capabilities).join(" ");
      const tags = pluginTags(entry).join(" ");
      const category_label = pluginCategoryLabel(entry) ?? "";
      const haystack = `${entry.display_name} ${entry.name} ${entry.description} ${category_label} ${tags} ${skills} ${mcp}`.toLocaleLowerCase();
      if (!haystack.includes(normalized_query)) return false;
    }
    return options.filters.every((filter) => matchesPluginFilter(entry, filter, options.capabilities));
  });
}

export function buildPluginShelves(
  entries: readonly PluginCatalogEntry[],
  tab: PluginCatalogTab,
  capabilities: RuntimeHostCapabilities | null,
): readonly PluginShelf[] {
  if (tab === "installed") {
    const active = entries.filter((item) => item.installed?.sha256 && item.installed.package_state === "available" && item.installed.enabled);
    const inactive = entries.filter((item) => !active.includes(item));
    return [
      {
        id: "installed-active",
        title: "已启用插件",
        subtitle: "当前已在会话与右侧工作台中激活，随时响应技能调用与工具能力。",
        entries: active,
      },
      {
        id: "installed-inactive",
        title: "已停用与保留数据",
        subtitle: "暂时停用、包异常或已卸载但保留配置的插件，可随时恢复或重新安装。",
        entries: inactive,
      },
    ].filter((shelf) => shelf.entries.length > 0);
  }

  const grouped = new Map<PluginCategory, PluginCatalogEntry[]>();
  for (const key of CATEGORY_SHELF_ORDER) grouped.set(key, []);

  for (const item of entries) {
    const category = pluginCategory(item) ?? "other";
    grouped.get(category)!.push(item);
  }

  const compareMarketplaceEntry = (left: PluginCatalogEntry, right: PluginCatalogEntry): number => {
    const left_featured = left.market?.featured ? 1 : 0;
    const right_featured = right.market?.featured ? 1 : 0;
    if (left_featured !== right_featured) return right_featured - left_featured;
    const left_sort = left.market?.sort_order ?? 0;
    const right_sort = right.market?.sort_order ?? 0;
    if (left_sort !== right_sort) return right_sort - left_sort;
    const left_compat = left.market ? marketCompatibility(left.market, capabilities).compatible : true;
    const right_compat = right.market ? marketCompatibility(right.market, capabilities).compatible : true;
    if (left_compat !== right_compat) return left_compat ? -1 : 1;
    const left_healthy = !left.installed || (Boolean(left.installed.sha256) && left.installed.package_state === "available" && left.installed.enabled);
    const right_healthy = !right.installed || (Boolean(right.installed.sha256) && right.installed.package_state === "available" && right.installed.enabled);
    if (left_healthy !== right_healthy) return left_healthy ? -1 : 1;
    return left.display_name.localeCompare(right.display_name, "zh-Hans-CN");
  };

  return CATEGORY_SHELF_ORDER
    .map((category) => {
      const shelf_entries = grouped.get(category) ?? [];
      shelf_entries.sort(compareMarketplaceEntry);
      const meta = PLUGIN_CATEGORY_SHELVES[category];
      return {
        id: `category-${category}`,
        title: meta.title,
        subtitle: meta.subtitle,
        entries: shelf_entries,
      };
    })
    .filter((shelf) => shelf.entries.length > 0);
}

export function pickFeaturedCandidates(
  entries: readonly PluginCatalogEntry[],
  capabilities: RuntimeHostCapabilities | null,
): readonly PluginCatalogEntry[] {
  // 只有当目录至少有 2 个插件时才展示多图标精选推荐横幅，避免单条目录重复渲染。
  if (entries.length < 2) return [];
  const scored = entries.map((entry, index) => {
    let score = 0;
    const compat = entry.market ? marketCompatibility(entry.market, capabilities).compatible : true;
    if (entry.market?.featured) score += 120;
    if (entry.market?.sort_order) score += Math.min(40, Math.max(-20, entry.market.sort_order * 0.5));
    if (!entry.installed && compat) score += 45;
    if (entry.installed?.sha256 && entry.installed.enabled && entry.installed.package_state === "available") score += 30;
    if (pluginHasWorkbench(entry, capabilities)) score += 20;
    if (pluginMcpNames(entry, capabilities).length > 0) score += 10;
    if (pluginSkillNames(entry, capabilities).length > 0) score += 8;
    if (entry.description.trim().length >= 10) score += 12;
    if (!compat) score -= 40;
    return { entry, score, index };
  });
  scored.sort((left, right) => (right.score - left.score) || (left.index - right.index));
  return scored.slice(0, 6).map((item) => item.entry);
}

export function computePluginReadiness(
  plugin: InstalledPluginSnapshot,
  skills_by_name: ReadonlyMap<string, SkillSummarySnapshot>,
): PluginReadinessSummary {
  const items: PluginReadinessBreakdownItem[] = [];
  const skill_count = plugin.skills.length;
  const mcp_count = plugin.mcp.length;
  const ui_count = plugin.ui?.entries.length ?? 0;

  for (const skill_name of plugin.skills) {
    const summary = skills_by_name.get(skill_name);
    const active = plugin.enabled && (summary ? summary.enabled && summary.health === "ready" : true);
    items.push({
      id: `skill:${skill_name}`,
      kind: "skill",
      label: `/${skill_name}`,
      status: !plugin.enabled ? "disabled" : active ? "ready" : "warning",
      detail: summary?.description || (plugin.enabled ? "已注册插件技能" : "插件已停用"),
    });
  }

  for (const mcp_key of plugin.mcp) {
    items.push({
      id: `mcp:${mcp_key}`,
      kind: "mcp",
      label: `MCP · ${mcp_key}`,
      status: plugin.enabled && plugin.package_state === "available" ? "ready" : "disabled",
      detail: plugin.enabled ? "托管 MCP 工具服务（可点击编辑配置）" : "随插件停用",
    });
  }

  for (const ui_entry of plugin.ui?.entries ?? []) {
    items.push({
      id: `ui:${ui_entry.id}`,
      kind: "ui",
      label: `${ui_entry.kind === "app" ? "右侧工作台" : "消息卡片"} · ${ui_entry.title}`,
      status: plugin.enabled ? "ready" : "disabled",
      detail: ui_entry.capabilities.length > 0 ? `能力：${ui_entry.capabilities.join(" / ")}` : "沙箱渲染入口",
    });
  }

  const required_configs = plugin.configuration.filter((field) => field.required);
  for (const field of required_configs) {
    items.push({
      id: `config:${field.name}`,
      kind: "config",
      label: `必要参数 · ${field.label}`,
      status: field.is_set ? "ready" : "warning",
      detail: field.is_set ? "已配置" : "尚未填写，请在下方配置",
    });
  }

  for (const software of plugin.external_software) {
    items.push({
      id: `software:${software.name}`,
      kind: "software",
      label: `外部软件 · ${software.display_name}`,
      status: software.is_set ? "ready" : "warning",
      detail: software.configured_path
        ? `已配置：${software.configured_path}`
        : software.detected_path
          ? `自动探测：${software.detected_path}`
          : "未配置路径",
    });
  }

  const missing_config_count = pluginMissingConfigCount(plugin);
  const missing_software_count = pluginMissingSoftwareCount(plugin);
  const total_count = items.length;
  const ready_count = items.filter((item) => item.status === "ready").length;
  const percent = total_count === 0
    ? (plugin.enabled && plugin.package_state === "available" ? 100 : 0)
    : Math.round((ready_count / total_count) * 100);

  let tone: "primary" | "warning" | "danger" = "primary";
  if (plugin.package_state !== "available") tone = "danger";
  else if (!plugin.enabled || missing_config_count > 0 || missing_software_count > 0) tone = "warning";

  return {
    percent,
    ready_count,
    total_count,
    tone,
    headline: pluginFaultSummary(plugin),
    skill_count,
    mcp_count,
    ui_count,
    missing_config_count,
    missing_software_count,
    items,
  };
}
