import { createHash } from 'node:crypto';
import { fields, invalid } from '../validation.js';
import type {
  OrganizationPluginSubscriptionEntity,
  PluginDistributionMode,
  PluginEntity,
  PluginPackageEntity,
} from './entity.js';
import type {
  PluginMetadataOverrides,
  PluginPreflightAgentImpact,
  PluginPreflightReport,
  PluginSourceMetadata,
  PluginUiSummary,
  PluginVersionDetail,
  PluginVersionSummary,
} from '../contracts/plugins.js';
import type { IconExt, IconMime } from './icons.js';
import { PluginError } from './errors.js';
import { PLUGIN_CATEGORIES, pluginName } from './manifest.js';
import type { PluginCategory, PluginManifest } from './manifest.js';

const versionPattern = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/;
const serverName = /^[a-z][a-z0-9._-]{0,63}$/;
const uuidPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

export type ResolveInput = {
  os: 'macos' | 'windows' | 'linux';
  arch: 'x64' | 'arm64';
  host_version: string;
  installed_version?: string;
  required_skills: string[];
  required_mcp: string[];
};

export type MetadataPatch = {
  display_name?: string | null;
  description?: string | null;
  category?: PluginCategory | null;
  tags?: string[] | null;
  featured?: boolean;
  sort_order?: number;
  clear_icon_override?: boolean;
};

export type DistributionPatch = {
  mode: PluginDistributionMode;
  organization_ids: string[];
};

export type SubscriptionPatch = {
  enabled: boolean;
  pinned_version: string | null;
  featured: boolean | null;
  sort_order: number | null;
  override_display_name: string | null;
  override_description: string | null;
  override_category?: PluginCategory | null;
  override_tags?: string[] | null;
  clear_icon_override?: boolean;
};

export type PublishTokenCreatePatch = {
  name: string;
  allowed_plugins: string[];
  allow_publish: boolean;
  expires_in_days?: number;
};

/** 版本只有三段安全整数；不接受范围、预发布标记或宽松 SemVer 转换。 */
export function versionParts(value: unknown): number[] {
  if (typeof value !== 'string' || !versionPattern.test(value)) invalid();
  const parts = value.split('.').map(Number);
  if (parts.some(part => !Number.isSafeInteger(part))) invalid();
  return parts;
}

export function compareVersions(left: string, right: string): number {
  const a = versionParts(left), b = versionParts(right);
  for (let index = 0; index < 3; index++) {
    if (a[index]! !== b[index]!) return a[index]! > b[index]! ? 1 : -1;
  }
  return 0;
}

export function validPluginName(value: string): string {
  if (!pluginName.test(value) || Buffer.byteLength(value) > 64) invalid();
  return value;
}

/** ETag 覆盖管理员可编辑元数据、分发与订阅状态；新草稿包上传不使说明表单失效。 */
export function pluginEtag(
  row: PluginEntity,
  subscription?: OrganizationPluginSubscriptionEntity | null,
  authorizedOrgIds?: readonly string[],
): string {
  const hash = createHash('sha256').update(JSON.stringify([
    row.id ?? row.name,
    row.name,
    row.display_name,
    row.description,
    row.publication,
    row.override_display_name ?? null,
    row.override_description ?? null,
    row.override_category ?? null,
    row.override_tags ?? null,
    row.override_icon_sha256 ?? null,
    row.featured ?? false,
    row.sort_order ?? 0,
    row.distribution_mode ?? 'disabled',
    authorizedOrgIds ? [...authorizedOrgIds].sort() : null,
    subscription
      ? [
          subscription.authorized,
          subscription.enabled,
          subscription.pinned_version,
          subscription.featured,
          subscription.sort_order,
          subscription.override_display_name,
          subscription.override_description,
          subscription.override_category ?? null,
          subscription.override_tags ?? null,
          subscription.override_icon_sha256 ?? null,
        ]
      : null,
  ])).digest('hex');
  return `"${hash}"`;
}

export function requireEtag(provided: string | undefined, current: string): void {
  if (!provided) throw new PluginError(428, 'PRECONDITION_REQUIRED');
  if (provided !== current) throw new PluginError(412, 'CONFIG_CHANGED');
}

function text(value: unknown, limit: number, allowEmpty = false): string {
  if (typeof value !== 'string' || (!allowEmpty && !value.trim()) ||
      [...value].length > limit || [...value].some(char => {
        const code = char.codePointAt(0)!;
        return code < 32 && ![9, 10, 13].includes(code) || code === 127;
      })) invalid();
  return value;
}

function parseOverrideTags(value: unknown): string[] | null {
  if (value === null) return null;
  if (!Array.isArray(value) || value.length > 6) invalid();
  const seen = new Set<string>();
  return value.map(item => {
    const tag = text(item, 32);
    if (tag !== tag.trim()) invalid();
    const key = tag.toLowerCase();
    if (seen.has(key)) invalid();
    seen.add(key);
    return tag;
  });
}

function parseOverrideCategory(value: unknown): PluginCategory | null {
  if (value === null) return null;
  if (typeof value !== 'string' || !(PLUGIN_CATEGORIES as readonly string[]).includes(value)) invalid();
  return value as PluginCategory;
}

/** 兼容旧版 { display_name, description } 以及新版可空差量覆写字段。 */
export function metadataInput(value: unknown): MetadataPatch {
  const input = fields(
    value,
    [],
    ['display_name', 'description', 'category', 'tags', 'featured', 'sort_order', 'clear_icon_override'],
  );
  const patch: MetadataPatch = {};
  if ('display_name' in input) {
    patch.display_name = input.display_name === null ? null : text(input.display_name, 128);
  }
  if ('description' in input) {
    patch.description = input.description === null ? null : text(input.description, 4096, true);
  }
  if ('category' in input) {
    patch.category = parseOverrideCategory(input.category);
  }
  if ('tags' in input) {
    patch.tags = parseOverrideTags(input.tags);
  }
  if ('featured' in input) {
    if (typeof input.featured !== 'boolean') invalid();
    patch.featured = input.featured;
  }
  if ('sort_order' in input) {
    if (typeof input.sort_order !== 'number' || !Number.isInteger(input.sort_order) ||
        input.sort_order < -10000 || input.sort_order > 10000) invalid();
    patch.sort_order = input.sort_order;
  }
  if ('clear_icon_override' in input) {
    if (typeof input.clear_icon_override !== 'boolean') invalid();
    patch.clear_icon_override = input.clear_icon_override;
  }
  return patch;
}

export function publicationInput(value: unknown): boolean {
  const input = fields(value, ['listed']);
  if (typeof input.listed !== 'boolean') invalid();
  return input.listed;
}

export function distributionInput(value: unknown): DistributionPatch {
  const input = fields(value, ['mode'], ['organization_ids']);
  if (input.mode !== 'disabled' && input.mode !== 'all' && input.mode !== 'selected') invalid();
  let organization_ids: string[] = [];
  if (input.organization_ids !== undefined) {
    if (!Array.isArray(input.organization_ids) || input.organization_ids.length > 500) invalid();
    const seen = new Set<string>();
    organization_ids = input.organization_ids.map(item => {
      if (typeof item !== 'string' || !uuidPattern.test(item)) invalid();
      const lower = item.toLowerCase();
      if (seen.has(lower)) invalid();
      seen.add(lower);
      return lower;
    });
  }
  return { mode: input.mode, organization_ids };
}

export function subscriptionInput(value: unknown): SubscriptionPatch {
  const input = fields(
    value,
    ['enabled'],
    [
      'pinned_version',
      'featured',
      'sort_order',
      'override_display_name',
      'override_description',
      'override_category',
      'override_tags',
      'clear_icon_override',
    ],
  );
  if (typeof input.enabled !== 'boolean') invalid();
  let pinned_version: string | null = null;
  if (input.pinned_version !== undefined && input.pinned_version !== null) {
    versionParts(input.pinned_version);
    pinned_version = input.pinned_version as string;
  }
  let featured: boolean | null = null;
  if (input.featured !== undefined && input.featured !== null) {
    if (typeof input.featured !== 'boolean') invalid();
    featured = input.featured;
  }
  let sort_order: number | null = null;
  if (input.sort_order !== undefined && input.sort_order !== null) {
    if (typeof input.sort_order !== 'number' || !Number.isInteger(input.sort_order) ||
        input.sort_order < -10000 || input.sort_order > 10000) invalid();
    sort_order = input.sort_order;
  }
  const override_display_name =
    input.override_display_name === undefined || input.override_display_name === null
      ? null
      : text(input.override_display_name, 128);
  const override_description =
    input.override_description === undefined || input.override_description === null
      ? null
      : text(input.override_description, 4096, true);
  const patch: SubscriptionPatch = {
    enabled: input.enabled,
    pinned_version,
    featured,
    sort_order,
    override_display_name,
    override_description,
  };
  if ('override_category' in input) {
    patch.override_category = parseOverrideCategory(input.override_category);
  }
  if ('override_tags' in input) {
    patch.override_tags = parseOverrideTags(input.override_tags);
  }
  if ('clear_icon_override' in input) {
    if (typeof input.clear_icon_override !== 'boolean') invalid();
    patch.clear_icon_override = input.clear_icon_override;
  }
  return patch;
}

export function versionStatusInput(value: unknown): 'published' | 'yanked' {
  const input = fields(value, ['status']);
  if (input.status !== 'published' && input.status !== 'yanked') invalid();
  return input.status;
}

export function publishTokenInput(value: unknown): PublishTokenCreatePatch {
  const input = fields(value, ['name'], ['allowed_plugins', 'allow_publish', 'expires_in_days']);
  const name = text(input.name, 64);
  let allowed_plugins: string[] = [];
  if (input.allowed_plugins !== undefined) {
    if (!Array.isArray(input.allowed_plugins) || input.allowed_plugins.length > 64) invalid();
    const seen = new Set<string>();
    allowed_plugins = input.allowed_plugins.map(item => {
      const pattern = text(item, 65);
      // 允许精确插件名或以 `-*` 结尾的前缀白名单（如 `brand-*`）。
      const valid = pattern.endsWith('*')
        ? pattern.length >= 2 && /^[a-z0-9-]+$/.test(pattern.slice(0, -1))
        : pluginName.test(pattern);
      if (!valid || seen.has(pattern)) invalid();
      seen.add(pattern);
      return pattern;
    });
  }
  const allow_publish = input.allow_publish === undefined ? false : input.allow_publish;
  if (typeof allow_publish !== 'boolean') invalid();
  let expires_in_days: number | undefined;
  if (input.expires_in_days !== undefined && input.expires_in_days !== null) {
    if (typeof input.expires_in_days !== 'number' || !Number.isInteger(input.expires_in_days) ||
        input.expires_in_days < 1 || input.expires_in_days > 365) invalid();
    expires_in_days = input.expires_in_days;
  }
  return { name, allowed_plugins, allow_publish, ...(expires_in_days === undefined ? {} : { expires_in_days }) };
}

function names(value: unknown, pattern: RegExp): string[] {
  if (!Array.isArray(value) || value.length > 256) invalid();
  const result = value.map(item => text(item, 128));
  if (result.some(item => !pattern.test(item)) || new Set(result).size !== result.length) invalid();
  return result;
}

export function resolveInput(value: unknown): ResolveInput {
  const input = fields(value, ['os', 'arch', 'host_version'],
    ['installed_version', 'required_skills', 'required_mcp']);
  if (!['macos', 'windows', 'linux'].includes(String(input.os)) ||
      !['x64', 'arm64'].includes(String(input.arch))) invalid();
  versionParts(input.host_version);
  if (input.installed_version !== undefined) versionParts(input.installed_version);
  return {
    os: input.os as ResolveInput['os'], arch: input.arch as ResolveInput['arch'],
    host_version: input.host_version as string,
    ...(input.installed_version === undefined ? {} : { installed_version: input.installed_version as string }),
    required_skills: names(input.required_skills ?? [], pluginName),
    required_mcp: names(input.required_mcp ?? [], serverName),
  };
}

export function uiSummaryFromManifest(manifest: PluginManifest): PluginUiSummary | undefined {
  const entries = manifest.ui?.entries ?? [];
  if (entries.length === 0) return undefined;
  let app_count = 0;
  let card_count = 0;
  for (const item of entries) {
    if (item.kind === 'app') app_count++;
    else card_count++;
  }
  return {
    app_count,
    card_count,
    entries: entries.map(item => ({ id: item.id, title: item.title, kind: item.kind })),
  };
}

export function packageSummary(row: PluginPackageEntity): PluginVersionSummary {
  const ui_summary = uiSummaryFromManifest(row.manifest);
  return {
    version: row.version,
    platforms: row.manifest.platforms,
    min_host_version: row.manifest.min_host_version,
    skills: row.manifest.skills,
    mcp: row.manifest.mcp,
    archive_format: row.archive_format,
    sha256: row.sha256,
    size_bytes: Number(row.size_bytes),
    status: row.status ?? 'published',
    ...(row.published_at ? { published_at: row.published_at.toISOString() } : {}),
    ...(row.yanked_at ? { yanked_at: row.yanked_at.toISOString() } : {}),
    ...(ui_summary ? { ui_summary } : {}),
    ...(row.manifest.category ? { category: row.manifest.category } : {}),
    ...(row.manifest.tags?.length ? { tags: row.manifest.tags } : {}),
    ...(row.manifest.release_notes !== undefined ? { release_notes: row.manifest.release_notes } : {}),
    ...(row.manifest.author ? { author: row.manifest.author } : {}),
    ...(row.manifest.homepage ? { homepage: row.manifest.homepage } : {}),
    ...(row.icon_sha256 ? { icon_sha256: row.icon_sha256 } : {}),
    ...(row.icon_mime ? { icon_mime: row.icon_mime } : {}),
  };
}

export function packageDetail(row: PluginPackageEntity): PluginVersionDetail {
  return {
    ...packageSummary(row),
    updated_at: row.updated_at.toISOString(),
    configuration: row.manifest.configuration,
    external_software: row.manifest.external_software,
    ui_entries: (row.manifest.ui?.entries ?? []).map(entry => ({
      id: entry.id,
      title: entry.title,
      kind: entry.kind,
      capabilities: entry.capabilities,
      ...(entry.icon ? { icon: entry.icon } : {}),
    })),
  };
}

/** 选取源码基准版本：若组织锁版且存在则返回锁版，否则取最高 published，再回退最高版本。 */
export function pickPrimaryPackage(
  packages: readonly PluginPackageEntity[],
  pinnedVersion?: string | null,
): PluginPackageEntity | undefined {
  if (packages.length === 0) return undefined;
  const sorted = [...packages].sort((a, b) => compareVersions(b.version, a.version));
  if (pinnedVersion) {
    const pinned = sorted.find(item => item.version === pinnedVersion);
    if (pinned) return pinned;
  }
  return sorted.find(item => item.status === 'published') ?? sorted[0];
}

export type EffectivePluginMetadata = {
  display_name: string;
  description: string;
  category?: PluginCategory;
  tags: string[];
  featured: boolean;
  sort_order: number;
  icon?: { sha256: string; ext: IconExt; mime: IconMime };
  author?: string;
  homepage?: string;
  source_metadata: PluginSourceMetadata;
  overrides: PluginMetadataOverrides;
};

/** 遵循「组织轻覆写 > 平台覆写 > 源码 manifest」合并展示元数据，升版自动更新未覆写字段。 */
export function resolveEffectiveMetadata(
  plugin: PluginEntity,
  packages: readonly PluginPackageEntity[],
  subscription?: OrganizationPluginSubscriptionEntity | null,
): EffectivePluginMetadata {
  const primary = pickPrimaryPackage(packages, subscription?.pinned_version);
  const sourceDisplayName = primary?.manifest.display_name ?? plugin.display_name;
  const sourceDescription = primary?.manifest.description ?? plugin.description;
  const sourceCategory = primary?.manifest.category;
  const sourceTags = primary?.manifest.tags ?? [];
  const sourceIcon = primary?.icon_sha256 && primary.icon_ext && primary.icon_mime
    ? { sha256: primary.icon_sha256, ext: primary.icon_ext, mime: primary.icon_mime }
    : undefined;
  const overrideIcon = plugin.override_icon_sha256 && plugin.override_icon_ext && plugin.override_icon_mime
    ? { sha256: plugin.override_icon_sha256, ext: plugin.override_icon_ext, mime: plugin.override_icon_mime }
    : undefined;
  const subOverrideIcon = subscription?.override_icon_sha256 && subscription.override_icon_ext && subscription.override_icon_mime
    ? { sha256: subscription.override_icon_sha256, ext: subscription.override_icon_ext, mime: subscription.override_icon_mime }
    : undefined;

  const display_name = subscription?.override_display_name ?? plugin.override_display_name ?? sourceDisplayName;
  const description = subscription?.override_description ?? plugin.override_description ?? sourceDescription;
  const category = subscription?.override_category ?? plugin.override_category ?? sourceCategory;
  const tags = subscription?.override_tags ?? plugin.override_tags ?? sourceTags;
  const featured = subscription?.featured ?? plugin.featured ?? false;
  const sort_order = subscription?.sort_order ?? plugin.sort_order ?? 0;
  const icon = subOverrideIcon ?? overrideIcon ?? sourceIcon;

  return {
    display_name,
    description,
    ...(category ? { category } : {}),
    tags,
    featured,
    sort_order,
    ...(icon ? { icon } : {}),
    ...(primary?.manifest.author ? { author: primary.manifest.author } : {}),
    ...(primary?.manifest.homepage ? { homepage: primary.manifest.homepage } : {}),
    source_metadata: {
      display_name: sourceDisplayName,
      description: sourceDescription,
      ...(sourceCategory ? { category: sourceCategory } : {}),
      tags: sourceTags,
      ...(primary?.manifest.author ? { author: primary.manifest.author } : {}),
      ...(primary?.manifest.homepage ? { homepage: primary.manifest.homepage } : {}),
      ...(sourceIcon ? { icon_sha256: sourceIcon.sha256 } : {}),
    },
    overrides: {
      display_name: plugin.override_display_name ?? null,
      description: plugin.override_description ?? null,
      category: plugin.override_category ?? null,
      tags: plugin.override_tags ?? null,
      icon_sha256: plugin.override_icon_sha256 ?? null,
    },
  };
}

/** 发布前自动体检：检测相比上一个正式版丢失的平台，以及受影响的中心智能体引用。 */
export function buildPreflightReport(
  target: PluginPackageEntity,
  allPackages: readonly PluginPackageEntity[],
  dependentAgents: readonly {
    name: string;
    organization_name?: string;
    skills: { name: string; plugin?: string }[];
    mcp: { name: string; plugin?: string }[];
  }[],
): PluginPreflightReport {
  const previous = [...allPackages]
    .filter(row => row.status === 'published' && row.version !== target.version)
    .sort((a, b) => compareVersions(b.version, a.version))[0];
  const targetPlatforms = new Set(target.manifest.platforms.map(p => `${p.os}-${p.arch}`));
  const dropped_platforms = (previous?.manifest.platforms ?? []).filter(
    p => !targetPlatforms.has(`${p.os}-${p.arch}`),
  );
  const impacted_agents: PluginPreflightAgentImpact[] = [];
  for (const agent of dependentAgents) {
    const missing_skills = agent.skills
      .filter(ref => ref.plugin === target.plugin_name && !target.manifest.skills.includes(ref.name))
      .map(ref => ref.name);
    const missing_mcp = agent.mcp
      .filter(ref => ref.plugin === target.plugin_name && !target.manifest.mcp.includes(ref.name))
      .map(ref => ref.name);
    if (missing_skills.length > 0 || missing_mcp.length > 0) {
      impacted_agents.push({
        agent_name: agent.name,
        ...(agent.organization_name ? { organization_name: agent.organization_name } : {}),
        missing_skills,
        missing_mcp,
      });
    }
  }
  return {
    version: target.version,
    ...(previous ? { previous_published_version: previous.version } : {}),
    dropped_platforms,
    impacted_agents,
    has_warnings: dropped_platforms.length > 0 || impacted_agents.length > 0,
  };
}

/** 分层过滤保留首个可解释的失败原因；只读候选，不改变安装或已分发状态。 */
export async function choosePackage(rows: PluginPackageEntity[], input: ResolveInput,
  available: (row: PluginPackageEntity) => Promise<boolean>): Promise<PluginPackageEntity> {
  const sorted = [...rows].sort((a, b) => compareVersions(b.version, a.version));
  const platform = sorted.filter(row => row.manifest.platforms.some(
    item => item.os === input.os && item.arch === input.arch));
  if (!platform.length) throw new PluginError(409, 'PLATFORM_UNSUPPORTED');
  const host = platform.filter(row => compareVersions(input.host_version, row.manifest.min_host_version) >= 0);
  if (!host.length) throw new PluginError(409, 'HOST_VERSION_UNSUPPORTED');
  const capabilities = host.filter(row => input.required_skills.every(name => row.manifest.skills.includes(name)) &&
    input.required_mcp.every(name => row.manifest.mcp.includes(name)));
  if (!capabilities.length) throw new PluginError(409, 'CAPABILITY_MISSING');
  // 已安装版本以上无候选时不能静默降级；此时没有可交付的更新包。
  for (const row of capabilities) {
    if (input.installed_version && compareVersions(row.version, input.installed_version) < 0) continue;
    if (await available(row)) return row;
  }
  throw new PluginError(503, 'PACKAGE_UNAVAILABLE');
}
