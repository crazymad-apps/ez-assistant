import { createReadStream, createWriteStream } from 'node:fs';
import { mkdtemp, rm, utimes } from 'node:fs/promises';
import { join, resolve } from 'node:path';
import { pipeline } from 'node:stream/promises';
import { afterAll, expect, it } from 'vitest';
import { ZipFile } from 'yazl';
import { scanArchiveAssets } from '../../dist/plugins/archive.js';
import {
  buildPreflightReport,
  distributionInput,
  metadataInput,
  packageSummary,
  publishTokenInput,
  resolveEffectiveMetadata,
  subscriptionInput,
} from '../../dist/plugins/catalog.js';
import { PluginFiles } from '../../dist/plugins/files.js';
import type {
  OrganizationPluginSubscriptionEntity,
  PluginEntity,
  PluginPackageEntity,
} from '../../dist/plugins/entity.js';

const root = await mkdtemp(resolve('../../.runtime-test/v038-f01-f02-unit-'));
afterAll(() => rm(root, { recursive: true }));

async function buildZip(entries: Record<string, Buffer | string>, filename: string) {
  const archive = new ZipFile();
  for (const [name, content] of Object.entries(entries)) {
    archive.addBuffer(Buffer.from(content), name, { compress: false });
  }
  archive.end();
  await pipeline(archive.outputStream, createWriteStream(filename));
}

const VALID_SVG =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><rect width="20" height="20" x="2" y="2"/></svg>';

it('归档校验聚合多个结构化诊断且不泄露服务端路径', async () => {
  const broken = join(root, 'multi-error.zip');
  await buildZip({
    'plugin.json': JSON.stringify({
      format_version: 3,
      name: 'multi-err',
      display_name: '多错测试',
      description: '测试结构化诊断',
      version: '1.0.0',
      platforms: [{ os: 'macos', arch: 'arm64' }],
      min_host_version: '0.38.0',
      skills: ['missing-skill'],
      mcp: ['missing-mcp'],
      configuration: [],
      external_software: [],
      icon: 'resources/missing.svg',
    }),
    'skills/undeclared-skill/SKILL.md': '---\nname: undeclared-skill\ndescription: extra\n---\n',
  }, broken);

  let caught: unknown;
  try {
    await scanArchiveAssets(broken, 'zip', new AbortController().signal);
  } catch (error) {
    caught = error;
  }
  expect(caught).toMatchObject({ code: 'PACKAGE_INVALID' });
  const diagnostics = (caught as { diagnostics?: { code: string; path?: string; message: string }[] }).diagnostics ?? [];
  expect(diagnostics.length).toBeGreaterThanOrEqual(4);
  expect(diagnostics.map(item => item.code)).toEqual(
    expect.arrayContaining(['ARCHIVE_UNDECLARED_ENTRY', 'SKILL_FILE_MISSING', 'ICON_FILE_MISSING', 'MCP_CONFIG_MISSING']),
  );
  for (const item of diagnostics) {
    expect(item.path ?? '').not.toContain(root);
    expect(item.message).not.toContain(root);
  }
});

it('v3 顶层图标与 v2 UI 回退图标均可安全提取并写入 icons/ 内容寻址存储，支持受控 GC', async () => {
  const v3Path = join(root, 'v3-icon.zip');
  await buildZip({
    'plugin.json': JSON.stringify({
      format_version: 3,
      name: 'v3-icon-plugin',
      display_name: '图标插件',
      description: '带图标',
      version: '1.0.0',
      platforms: [{ os: 'macos', arch: 'arm64' }],
      min_host_version: '0.38.0',
      skills: ['hello'],
      mcp: [],
      configuration: [],
      external_software: [],
      icon: 'resources/logo.svg',
      category: 'design',
      tags: ['ui', 'icon'],
      release_notes: '初始版本',
    }),
    'skills/hello/SKILL.md': '---\nname: hello\ndescription: Say hello\n---\nHi',
    'resources/logo.svg': VALID_SVG,
  }, v3Path);

  const v2Path = join(root, 'v2-fallback-icon.zip');
  await buildZip({
    'plugin.json': JSON.stringify({
      format_version: 2,
      name: 'v2-ui-plugin',
      display_name: 'V2 工作台',
      description: '旧包回退图标',
      version: '1.0.0',
      platforms: [{ os: 'macos', arch: 'arm64' }],
      min_host_version: '0.33.0',
      skills: [],
      mcp: [],
      configuration: [],
      external_software: [],
      ui: {
        entries: [{
          id: 'studio',
          title: '工作台',
          kind: 'app',
          resource: { type: 'package', path: 'resources/app.html' },
          icon: 'resources/app-icon.svg',
          input_schema: { type: 'object' },
          capabilities: ['open-app'],
          csp: {},
        }],
      },
    }),
    'resources/app.html': '<!doctype html><p>hi</p>',
    'resources/app-icon.svg': VALID_SVG,
  }, v2Path);

  const storage = new PluginFiles(join(root, 'plugin-storage'));
  await storage.initialize();
  try {
    const p3 = await storage.run(signal => storage.receive(createReadStream(v3Path), 'zip', signal));
    expect(p3.icon?.mime).toBe('image/svg+xml');
    await storage.publish(p3);
    expect(await storage.checkIcon(p3.icon!.sha256, p3.icon!.ext)).toBe(true);
    expect((await storage.readIcon(p3.icon!.sha256, p3.icon!.ext)).toString('utf8')).toBe(VALID_SVG);

    const p2 = await storage.run(signal => storage.receive(createReadStream(v2Path), 'zip', signal));
    expect(p2.icon?.sha256).toBe(p3.icon?.sha256);
    await storage.publish(p2);

    // 将包和图标的 mtime 回拨至 48 小时前，验证未引用文件可被 GC 清理，已引用文件保留。
    const oldTime = new Date(Date.now() - 48 * 60 * 60 * 1000);
    await utimes(storage.packagePath(p2.sha256, 'zip'), oldTime, oldTime);
    await utimes(storage.iconPath(p3.icon!.sha256, p3.icon!.ext), oldTime, oldTime);

    const gc = await storage.garbageCollect(
      new Set([`${p3.sha256}.zip`]),
      new Set(),
    );
    expect(gc.removedPackages).toBe(1);
    expect(gc.removedIcons).toBe(1);
    expect(await storage.check(p3.sha256, 'zip', p3.size)).toBe(true);
    expect(await storage.check(p2.sha256, 'zip', p2.size)).toBe(false);
    expect(await storage.checkIcon(p3.icon!.sha256, p3.icon!.ext)).toBe(false);
  } finally {
    await storage.close();
  }
});

it('源码基准 + 平台覆写 + 组织轻覆写按优先级合并，清空覆写后自动恢复源码', () => {
  const pkg = {
    version: '1.1.0',
    status: 'published',
    sha256: 'a'.repeat(64),
    size_bytes: '1024',
    archive_format: 'zip',
    icon_sha256: 'b'.repeat(64),
    icon_ext: 'svg',
    icon_mime: 'image/svg+xml',
    updated_at: new Date(),
    manifest: {
      format_version: 3,
      name: 'demo',
      display_name: '源码名称',
      description: '源码简介',
      version: '1.1.0',
      platforms: [{ os: 'macos', arch: 'arm64' }],
      min_host_version: '0.38.0',
      skills: ['s1'],
      mcp: [],
      configuration: [],
      external_software: [],
      category: 'data',
      tags: ['voc'],
      release_notes: '新增洞察',
      author: 'Moki Team',
      ui: {
        entries: [{
          id: 'studio',
          title: '洞察工作台',
          kind: 'app',
          resource: { type: 'package', path: 'resources/app.html' },
          input_schema: {},
          capabilities: [],
          csp: { connectDomains: [], resourceDomains: [], frameDomains: [], baseUriDomains: [] },
          readable_snapshot_schemas: [],
        }],
      },
    },
  } as unknown as PluginPackageEntity;

  const summary = packageSummary(pkg);
  expect(summary.ui_summary).toEqual({
    app_count: 1,
    card_count: 0,
    entries: [{ id: 'studio', title: '洞察工作台', kind: 'app' }],
  });
  expect(summary.category).toBe('data');
  expect(summary.release_notes).toBe('新增洞察');

  const plugin = {
    id: '11111111-1111-1111-1111-111111111111',
    scope: 'system',
    name: 'demo',
    display_name: '旧名称',
    description: '旧简介',
    publication: 'listed',
    override_display_name: '平台覆写名',
    override_description: null,
    override_category: 'operations',
    override_tags: null,
    override_icon_sha256: null,
    override_icon_ext: null,
    override_icon_mime: null,
    featured: true,
    sort_order: 10,
    distribution_mode: 'all',
  } as unknown as PluginEntity;

  const sub = {
    enabled: true,
    pinned_version: null,
    featured: false,
    sort_order: 5,
    override_display_name: '组织定制名',
    override_description: null,
    override_category: 'marketing',
    override_tags: ['org-tag'],
    override_icon_sha256: 'c'.repeat(64),
    override_icon_ext: 'png',
    override_icon_mime: 'image/png',
  } as unknown as OrganizationPluginSubscriptionEntity;

  const merged = resolveEffectiveMetadata(plugin, [pkg], sub);
  expect(merged.display_name).toBe('组织定制名');
  expect(merged.description).toBe('源码简介');
  expect(merged.category).toBe('marketing');
  expect(merged.tags).toEqual(['org-tag']);
  expect(merged.featured).toBe(false);
  expect(merged.sort_order).toBe(5);
  expect(merged.icon?.sha256).toBe('c'.repeat(64));
  expect(merged.source_metadata.display_name).toBe('源码名称');

  // 清空组织覆写后回退至平台覆写与源码
  const clearedSub = {
    ...sub,
    override_category: null,
    override_tags: null,
    override_icon_sha256: null,
    override_icon_ext: null,
    override_icon_mime: null,
  } as unknown as OrganizationPluginSubscriptionEntity;
  const fallback = resolveEffectiveMetadata(plugin, [pkg], clearedSub);
  expect(fallback.category).toBe('operations');
  expect(fallback.tags).toEqual(['voc']);
  expect(fallback.icon?.sha256).toBe('b'.repeat(64));
});

it('发布前体检准确报告缺平台与受影响智能体能力', () => {
  const prev = {
    plugin_name: 'demo',
    version: '1.0.0',
    status: 'published',
    manifest: {
      platforms: [{ os: 'macos', arch: 'arm64' }, { os: 'windows', arch: 'x64' }],
      skills: ['s1', 's2'],
      mcp: ['m1'],
    },
  } as unknown as PluginPackageEntity;
  const next = {
    plugin_name: 'demo',
    version: '2.0.0',
    status: 'draft',
    manifest: {
      platforms: [{ os: 'macos', arch: 'arm64' }],
      skills: ['s1'],
      mcp: [],
    },
  } as unknown as PluginPackageEntity;

  const report = buildPreflightReport(next, [prev, next], [{
    name: 'sales-bot',
    organization_name: '默认组织',
    skills: [{ name: 's1', plugin: 'demo' }, { name: 's2', plugin: 'demo' }],
    mcp: [{ name: 'm1', plugin: 'demo' }],
  }]);
  expect(report.has_warnings).toBe(true);
  expect(report.dropped_platforms).toEqual([{ os: 'windows', arch: 'x64' }]);
  expect(report.impacted_agents).toEqual([{
    agent_name: 'sales-bot',
    organization_name: '默认组织',
    missing_skills: ['s2'],
    missing_mcp: ['m1'],
  }]);
});

it('管理输入校验器严格约束元数据、分发、订阅与发布凭据字段', () => {
  expect(metadataInput({ display_name: null, featured: true, sort_order: 20 })).toEqual({
    display_name: null,
    featured: true,
    sort_order: 20,
  });
  expect(() => metadataInput({ sort_order: 999999 })).toThrow();
  expect(distributionInput({ mode: 'selected', organization_ids: ['11111111-1111-1111-1111-111111111111'] }))
    .toEqual({ mode: 'selected', organization_ids: ['11111111-1111-1111-1111-111111111111'] });
  expect(() => distributionInput({ mode: 'selected', organization_ids: ['not-a-uuid'] })).toThrow();
  expect(subscriptionInput({
    enabled: true,
    pinned_version: '1.2.3',
    override_category: 'design',
    override_tags: ['team'],
    clear_icon_override: true,
  })).toMatchObject({
    pinned_version: '1.2.3',
    override_category: 'design',
    override_tags: ['team'],
    clear_icon_override: true,
  });
  expect(() => subscriptionInput({ enabled: true, pinned_version: '1.2' })).toThrow();
  expect(publishTokenInput({ name: 'ci-bot', allowed_plugins: ['brand-*', 'exact-name'], allow_publish: true, expires_in_days: 30 }))
    .toEqual({ name: 'ci-bot', allowed_plugins: ['brand-*', 'exact-name'], allow_publish: true, expires_in_days: 30 });
  expect(() => publishTokenInput({ name: 'ci-bot', expires_in_days: 999 })).toThrow();
});
