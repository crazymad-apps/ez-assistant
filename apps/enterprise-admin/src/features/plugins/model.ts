import type { PluginRecord, PluginVersionSummary } from '../../request/openapi';
import type { PluginAdminScope } from '../../request/plugins';

export type PluginCategoryValue = NonNullable<PluginRecord['category']>;

export const PLUGIN_CATEGORY_OPTIONS: readonly { value: PluginCategoryValue; label: string }[] = [
  { value: 'productivity', label: '效率工具' },
  { value: 'development', label: '研发工程' },
  { value: 'data', label: '数据分析' },
  { value: 'design', label: '设计创意' },
  { value: 'marketing', label: '营销增长' },
  { value: 'operations', label: '运营电商' },
  { value: 'communication', label: '沟通协作' },
  { value: 'other', label: '其他' },
];

const CATEGORY_LABELS = new Map<string, string>(PLUGIN_CATEGORY_OPTIONS.map((item) => [item.value, item.label]));

export function categoryLabel(value?: string | null): string {
  if (!value) return '未分类';
  return CATEGORY_LABELS.get(value) ?? value;
}

export function pluginDetailPath(
  name: string,
  scope: PluginAdminScope = 'organization',
  source?: 'shared' | 'organization',
) {
  const base = scope === 'system' ? '/system-plugins/detail' : '/plugins/detail';
  const query = new URLSearchParams({ name });
  if (scope === 'organization' && source) query.set('source', source);
  return `${base}?${query.toString()}`;
}

export function pluginListPath(scope: PluginAdminScope = 'organization') {
  return scope === 'system' ? '/system-plugins' : '/plugins';
}

export function publicationLabel(value: PluginRecord['publication']) {
  switch (value) {
    case 'unpublished':
      return '未上架';
    case 'listed':
      return '在架';
    case 'deprecated':
      return '已下架';
  }
}

export function versionStatusLabel(value: PluginVersionSummary['status']) {
  switch (value) {
    case 'draft':
      return '草稿';
    case 'published':
      return '已发布';
    case 'yanked':
      return '已撤回';
  }
}

export function versionStatusColor(value: PluginVersionSummary['status']) {
  switch (value) {
    case 'published':
      return 'success';
    case 'draft':
      return 'processing';
    case 'yanked':
      return 'warning';
  }
}

export function distributionLabel(mode?: PluginRecord['distribution_mode'], count?: number) {
  switch (mode) {
    case 'all':
      return `全组织开放${count !== undefined ? `（${count}）` : ''}`;
    case 'selected':
      return `白名单（${count ?? 0} 个组织）`;
    default:
      return '未对外共享';
  }
}

export function platformLabel(version: PluginVersionSummary) {
  return version.platforms.map((item) => `${item.os}-${item.arch}`).join('、');
}

export function versionCompare(left: string, right: string) {
  const a = left.split('.').map(Number),
    b = right.split('.').map(Number);
  for (let index = 0; index < 3; index++) {
    if (a[index] !== b[index]) return (b[index] ?? 0) - (a[index] ?? 0);
  }
  return 0;
}

export function latestVersion(versions: readonly PluginVersionSummary[]): PluginVersionSummary | undefined {
  const sorted = [...versions].sort((a, b) => versionCompare(a.version, b.version));
  return sorted.find((v) => v.status === 'published') ?? sorted[0];
}

export function formatBytes(bytes: number): string {
  if (bytes >= 1024 * 1024) return `${(bytes / 1024 / 1024).toFixed(1)} MiB`;
  return `${Math.max(1, Math.round(bytes / 1024))} KiB`;
}
