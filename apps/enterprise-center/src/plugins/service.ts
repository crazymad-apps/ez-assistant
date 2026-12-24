import { createHash, randomBytes } from 'node:crypto';
import { unlink } from 'node:fs/promises';
import type { Readable } from 'node:stream';
import { In } from 'typeorm';
import type { DataSource, EntityManager } from 'typeorm';
import type { IdentityService } from '../identity/service.js';
import { IdentityError } from '../identity/errors.js';
import type {
  PackageCurrent,
  PackageUploadResult,
  PluginDetail,
  PluginGcResult,
  PluginOrganizationGrant,
  PluginPreflightReport,
  PluginPublishTokenCreated,
  PluginPublishTokenRecord,
  PluginRecord,
  PluginResolution,
} from '../contracts/plugins.js';
import {
  OrganizationPluginSubscriptionEntity,
  PluginEntity,
  PluginPackageEntity,
  PluginPublishTokenEntity,
} from './entity.js';
import type { PluginScope } from './entity.js';
import {
  buildPreflightReport,
  choosePackage,
  compareVersions,
  distributionInput,
  metadataInput,
  packageDetail,
  packageSummary,
  pickPrimaryPackage,
  pluginEtag,
  publicationInput,
  publishTokenInput,
  requireEtag,
  resolveEffectiveMetadata,
  resolveInput,
  subscriptionInput,
  validPluginName,
  versionParts,
  versionStatusInput,
} from './catalog.js';
import { PluginFiles } from './files.js';
import type { PreparedPackage } from './files.js';
import { validateIcon } from './icons.js';
import type { IconExt, IconMime } from './icons.js';
import { PluginError } from './errors.js';
import { pluginName } from './manifest.js';

type PublishActor = {
  actorUserId: number;
  scope: PluginScope;
  organizationId: string | null;
  publishToken?: PluginPublishTokenEntity;
};

type OrganizationRow = { id: string; name: string };
type AgentDependencyRow = {
  name: string;
  organization_id: string;
  organization_name?: string;
  skills: { name: string; plugin?: string }[];
  mcp: { name: string; plugin?: string }[];
};

const uuidPattern = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function sha256Hex(value: string): string {
  return createHash('sha256').update(value, 'utf8').digest('hex');
}

function matchesAllowedPlugin(patterns: readonly string[], name: string): boolean {
  if (patterns.length === 0) return true;
  return patterns.some(pattern => (pattern.endsWith('*') ? name.startsWith(pattern.slice(0, -1)) : pattern === name));
}

function iconExtFromContentType(contentType: string | undefined): IconExt | null {
  const normalized = (contentType ?? '').split(';')[0]?.trim().toLowerCase();
  if (normalized === 'image/png') return 'png';
  if (normalized === 'image/webp') return 'webp';
  if (normalized === 'image/svg+xml') return 'svg';
  return null;
}

/** 文件先独立发布，数据库再持有唯一当前引用；支持系统共享库与组织私有库两级治理。 */
export class PluginService {
  constructor(
    private readonly identities: IdentityService,
    private readonly source: DataSource | undefined,
    readonly files: PluginFiles,
  ) {}

  onModuleDestroy(): Promise<void> { return this.files.close(); }

  private get manager(): EntityManager {
    if (!this.source?.isInitialized) throw new IdentityError(503, 'SERVICE_UNAVAILABLE');
    return this.source.manager;
  }

  /** 校验受限 Publish Token（用于大包上传前准入与事务内二次核验）。 */
  async authenticatePublishToken(
    token: string | undefined,
    expectedScope: PluginScope,
    options: { pluginName?: string; requirePublish?: boolean; manager?: EntityManager } = {},
  ): Promise<PublishActor> {
    if (!token || !token.startsWith('mpt_')) throw new IdentityError(401, 'AUTH_FAILED');
    const manager = options.manager ?? this.manager;
    const row = await manager.getRepository(PluginPublishTokenEntity).findOneBy({ token_hash: sha256Hex(token) });
    if (!row || row.revoked_at !== null || (row.expires_at !== null && row.expires_at.getTime() <= Date.now())) {
      throw new IdentityError(401, 'AUTH_FAILED');
    }
    if (row.scope !== expectedScope) {
      throw new PluginError(403, 'PUBLISH_TOKEN_SCOPE_DENIED');
    }
    if (options.pluginName && !matchesAllowedPlugin(row.allowed_plugins, options.pluginName)) {
      throw new PluginError(403, 'PUBLISH_TOKEN_SCOPE_DENIED');
    }
    if (options.requirePublish && !row.allow_publish) {
      throw new PluginError(403, 'PUBLISH_TOKEN_SCOPE_DENIED');
    }
    return {
      actorUserId: Number(row.created_by_user_id),
      scope: row.scope,
      organizationId: row.organization_id,
      publishToken: row,
    };
  }

  private async resolveWriter(
    manager: EntityManager,
    token: string | undefined,
    scope: PluginScope,
    options: { pluginName?: string; requirePublish?: boolean } = {},
  ): Promise<PublishActor> {
    if (token?.startsWith('mpt_')) {
      return this.authenticatePublishToken(token, scope, { ...options, manager });
    }
    if (scope === 'system') {
      const user = await this.identities.requireAdmin(manager, token);
      return { actorUserId: user.id, scope: 'system', organizationId: null };
    }
    const { user, organizationId } = await this.identities.requireOrganizationAdmin(manager, token);
    return { actorUserId: user.id, scope: 'organization', organizationId };
  }

  private async findScopedPlugin(
    manager: EntityManager,
    scope: PluginScope,
    organizationId: string | null,
    name: string,
  ): Promise<{ plugin: PluginEntity; packages: PluginPackageEntity[] }> {
    const repo = manager.getRepository(PluginEntity);
    const plugin = scope === 'system'
      ? await repo.findOneBy({ scope: 'system', name })
      : await repo.findOneBy({ scope: 'organization', organization_id: organizationId!, name });
    if (!plugin) throw new PluginError(404, 'PLUGIN_NOT_FOUND');
    const packages = await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: plugin.id });
    return { plugin, packages };
  }

  /** 判断系统共享插件对指定组织是否已授权可见。 */
  private isSharedAuthorizedForOrg(
    plugin: PluginEntity,
    subscription?: OrganizationPluginSubscriptionEntity | null,
  ): boolean {
    if (plugin.scope !== 'system') return false;
    if (plugin.distribution_mode === 'all') return true;
    if (plugin.distribution_mode === 'selected') return subscription?.authorized === true;
    return false;
  }

  /** 按组织订阅与版本三态过滤出当前允许对成员交付的版本集合。 */
  private deliverablePackages(
    packages: readonly PluginPackageEntity[],
    pinnedVersion?: string | null,
  ): { packages: PluginPackageEntity[]; pinnedUnavailable: boolean } {
    const published = packages.filter(row => row.status === 'published');
    if (pinnedVersion) {
      const matched = published.filter(row => row.version === pinnedVersion);
      return { packages: matched, pinnedUnavailable: matched.length === 0 };
    }
    return { packages: published, pinnedUnavailable: false };
  }

  /** 构造统一列表投影记录（供系统库、组织库与成员运行时共用）。 */
  private buildRecord(
    plugin: PluginEntity,
    packages: readonly PluginPackageEntity[],
    options: {
      subscription?: OrganizationPluginSubscriptionEntity | null;
      authorizedOrgCount?: number;
      conflictWithShared?: boolean;
      runtimeOnly?: boolean;
    } = {},
  ): PluginRecord {
    const sub = options.subscription ?? null;
    const effective = resolveEffectiveMetadata(plugin, packages, sub);
    const { packages: deliverable, pinnedUnavailable } = this.deliverablePackages(packages, sub?.pinned_version);
    const visiblePackages = options.runtimeOnly ? deliverable : packages;
    const sorted = [...visiblePackages].sort((a, b) => compareVersions(b.version, a.version));
    return {
      name: plugin.name,
      display_name: effective.display_name,
      description: effective.description,
      publication: plugin.publication,
      source: plugin.scope === 'system' ? 'shared' : 'organization',
      ...(effective.category ? { category: effective.category } : {}),
      tags: effective.tags,
      featured: effective.featured,
      sort_order: effective.sort_order,
      ...(effective.icon ? { icon_sha256: effective.icon.sha256, icon_mime: effective.icon.mime } : {}),
      ...(effective.author ? { author: effective.author } : {}),
      ...(effective.homepage ? { homepage: effective.homepage } : {}),
      ...(plugin.scope === 'system' ? { distribution_mode: plugin.distribution_mode } : {}),
      ...(options.authorizedOrgCount !== undefined ? { authorized_organization_count: options.authorizedOrgCount } : {}),
      ...(plugin.scope === 'system' && options.subscription !== undefined
        ? {
            org_enabled: sub ? sub.enabled : true,
            pinned_version: sub?.pinned_version ?? null,
            pinned_version_unavailable: Boolean(sub?.pinned_version && pinnedUnavailable),
          }
        : {}),
      ...(options.conflictWithShared !== undefined ? { conflict_with_shared: options.conflictWithShared } : {}),
      updated_at: plugin.updated_at.toISOString(),
      versions: sorted.map(packageSummary),
    };
  }

  private async queryDependentAgents(
    manager: EntityManager,
    name: string,
    organizationId?: string,
  ): Promise<AgentDependencyRow[]> {
    if (organizationId) {
      return manager.query<AgentDependencyRow[]>(
        `SELECT a.name, a.organization_id, a.skills, a.mcp
         FROM public.custom_agents a
         WHERE a.organization_id = $2
           AND (EXISTS (SELECT 1 FROM jsonb_array_elements(a.skills) AS ref(value) WHERE ref.value->>'plugin' = $1)
             OR EXISTS (SELECT 1 FROM jsonb_array_elements(a.mcp) AS ref(value) WHERE ref.value->>'plugin' = $1))
         ORDER BY a.name`,
        [name, organizationId],
      );
    }
    return manager.query<AgentDependencyRow[]>(
      `SELECT a.name, a.organization_id, o.name AS organization_name, a.skills, a.mcp
       FROM public.custom_agents a
       JOIN public.organizations o ON o.id = a.organization_id
       WHERE EXISTS (SELECT 1 FROM jsonb_array_elements(a.skills) AS ref(value) WHERE ref.value->>'plugin' = $1)
          OR EXISTS (SELECT 1 FROM jsonb_array_elements(a.mcp) AS ref(value) WHERE ref.value->>'plugin' = $1)
       ORDER BY o.name, a.name`,
      [name],
    );
  }

  private async buildSystemDetail(manager: EntityManager, name: string): Promise<{ body: PluginDetail; etag: string }> {
    const { plugin, packages } = await this.findScopedPlugin(manager, 'system', null, name);
    const orgs = await manager.query<OrganizationRow[]>('SELECT id, name FROM public.organizations ORDER BY name ASC');
    const subs = await manager.getRepository(OrganizationPluginSubscriptionEntity).findBy({ plugin_id: plugin.id });
    const subByOrg = new Map(subs.map(item => [item.organization_id, item]));
    const privateConflicts = await manager.getRepository(PluginEntity).findBy({ scope: 'organization', name });
    const conflictOrgIds = new Set(privateConflicts.map(row => row.organization_id).filter(Boolean));
    const organizations: PluginOrganizationGrant[] = orgs.map(org => {
      const sub = subByOrg.get(org.id);
      const hasConflict = conflictOrgIds.has(org.id);
      const authorized = plugin.distribution_mode === 'all' ? !hasConflict : sub?.authorized === true;
      return {
        organization_id: org.id,
        organization_name: org.name,
        authorized,
        enabled: sub ? sub.enabled : true,
        pinned_version: sub?.pinned_version ?? null,
        has_private_conflict: hasConflict,
      };
    });
    const authorizedOrgIds = subs.filter(item => item.authorized).map(item => item.organization_id);
    const authorizedCount = plugin.distribution_mode === 'all'
      ? orgs.filter(org => !conflictOrgIds.has(org.id)).length
      : plugin.distribution_mode === 'selected'
        ? authorizedOrgIds.length
        : 0;
    const dependents = await this.queryDependentAgents(manager, name);
    const effective = resolveEffectiveMetadata(plugin, packages);
    const versions = [...packages].sort((a, b) => compareVersions(b.version, a.version)).map(packageDetail);
    const record = this.buildRecord(plugin, packages, { authorizedOrgCount: authorizedCount });
    return {
      body: {
        ...record,
        versions,
        dependent_agents: dependents.map(item =>
          item.organization_name ? `${item.organization_name} / ${item.name}` : item.name),
        source_metadata: effective.source_metadata,
        overrides: effective.overrides,
        organizations,
      },
      etag: pluginEtag(plugin, null, authorizedOrgIds),
    };
  }

  private async buildOrganizationDetail(
    manager: EntityManager,
    organizationId: string,
    name: string,
    requestedSource?: 'shared' | 'organization',
  ): Promise<{ body: PluginDetail; etag: string }> {
    const privatePlugin = await manager.getRepository(PluginEntity).findOneBy({
      scope: 'organization',
      organization_id: organizationId,
      name,
    });
    const sharedPlugin = await manager.getRepository(PluginEntity).findOneBy({ scope: 'system', name });
    const sharedSub = sharedPlugin
      ? await manager.getRepository(OrganizationPluginSubscriptionEntity).findOneBy({
          organization_id: organizationId,
          plugin_id: sharedPlugin.id,
        })
      : null;
    const sharedAuthorized = Boolean(sharedPlugin && this.isSharedAuthorizedForOrg(sharedPlugin, sharedSub));

    let chosen: PluginEntity | null = null;
    if (requestedSource === 'shared') {
      chosen = sharedAuthorized ? sharedPlugin : null;
    } else if (requestedSource === 'organization') {
      chosen = privatePlugin;
    } else {
      // 默认优先本组织私有插件（保护历史同名数据），否则使用已授权平台共享插件。
      chosen = privatePlugin ?? (sharedAuthorized ? sharedPlugin : null);
    }
    if (!chosen) throw new PluginError(404, 'PLUGIN_NOT_FOUND');

    const packages = await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: chosen.id });
    const isShared = chosen.scope === 'system';
    const visiblePackages = isShared ? packages.filter(row => row.status !== 'draft') : packages;
    const sub = isShared ? sharedSub : null;
    const effective = resolveEffectiveMetadata(chosen, visiblePackages, sub);
    const { pinnedUnavailable } = this.deliverablePackages(visiblePackages, sub?.pinned_version);
    const dependents = await this.queryDependentAgents(manager, name, organizationId);
    const record = this.buildRecord(chosen, visiblePackages, {
      ...(isShared ? { subscription: sub } : {}),
      conflictWithShared: Boolean(privatePlugin && sharedAuthorized),
    });
    return {
      body: {
        ...record,
        versions: [...visiblePackages].sort((a, b) => compareVersions(b.version, a.version)).map(packageDetail),
        dependent_agents: dependents.map(item => item.name),
        source_metadata: effective.source_metadata,
        overrides: effective.overrides,
        ...(isShared
          ? {
              subscription: {
                enabled: sub ? sub.enabled : true,
                pinned_version: sub?.pinned_version ?? null,
                featured: sub?.featured ?? null,
                sort_order: sub?.sort_order ?? null,
                override_display_name: sub?.override_display_name ?? null,
                override_description: sub?.override_description ?? null,
                override_category: sub?.override_category ?? null,
                override_tags: sub?.override_tags ?? null,
                override_icon_sha256: sub?.override_icon_sha256 ?? null,
                platform_featured: chosen.featured,
                platform_sort_order: chosen.sort_order,
                pinned_version_unavailable: Boolean(sub?.pinned_version && pinnedUnavailable),
              },
            }
          : {}),
      },
      etag: pluginEtag(chosen, sub),
    };
  }

  /** 为自定义智能体依赖诊断提供当前组织合并后的有效插件与包集合。 */
  async organizationEffectiveFacts(
    manager: EntityManager,
    organizationId: string,
  ): Promise<{ plugins: PluginEntity[]; packages: PluginPackageEntity[] }> {
    const privatePlugins = await manager.getRepository(PluginEntity).findBy({
      scope: 'organization',
      organization_id: organizationId,
    });
    const privateNames = new Set(privatePlugins.map(item => item.name));
    const systemPlugins = await manager.getRepository(PluginEntity).findBy({ scope: 'system' });
    const subs = await manager.getRepository(OrganizationPluginSubscriptionEntity).findBy({ organization_id: organizationId });
    const subByPlugin = new Map(subs.map(item => [item.plugin_id, item]));

    const effectivePlugins: PluginEntity[] = [...privatePlugins];
    const effectiveIds: string[] = privatePlugins.map(item => item.id);
    const subByEffectiveId = new Map<string, OrganizationPluginSubscriptionEntity>();

    for (const shared of systemPlugins) {
      if (privateNames.has(shared.name)) continue;
      const sub = subByPlugin.get(shared.id) ?? null;
      if (!this.isSharedAuthorizedForOrg(shared, sub)) continue;
      // 组织停用共享插件时投影为 deprecated，让 Agent 诊断清晰识别为已停用。
      const orgEnabled = sub ? sub.enabled : true;
      const projected = Object.assign(Object.create(Object.getPrototypeOf(shared)), shared, {
        publication: orgEnabled ? shared.publication : 'deprecated',
      }) as PluginEntity;
      effectivePlugins.push(projected);
      effectiveIds.push(shared.id);
      if (sub) subByEffectiveId.set(shared.id, sub);
    }

    if (effectiveIds.length === 0) return { plugins: [], packages: [] };
    const pluginById = new Map(effectivePlugins.map(item => [item.id, item]));
    const allPackages = await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: In(effectiveIds) });
    const packages = allPackages.filter(row => {
      const owner = pluginById.get(row.plugin_id);
      const sub = subByEffectiveId.get(row.plugin_id);
      if (row.status === 'yanked') return false;
      if (sub?.pinned_version) return row.status === 'published' && row.version === sub.pinned_version;
      // 平台共享插件以及已上架组织私有插件仅将正式发布版本视作可用能力，避免未发布草稿误判为可用。
      if (owner?.scope === 'system' || owner?.publication === 'listed') {
        return row.status === 'published';
      }
      return true;
    });
    return { plugins: effectivePlugins, packages };
  }

  // ==================== 系统共享插件库 ====================

  async listSystem(token: string | undefined): Promise<PluginRecord[]> {
    const manager = this.manager;
    await this.identities.requireAdmin(manager, token);
    const plugins = await manager.getRepository(PluginEntity).find({
      where: { scope: 'system' },
      order: { featured: 'DESC', sort_order: 'DESC', name: 'ASC' },
    });
    const ids = plugins.map(item => item.id);
    const packages = ids.length
      ? await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: In(ids) })
      : [];
    const subs = ids.length
      ? await manager.getRepository(OrganizationPluginSubscriptionEntity).findBy({ plugin_id: In(ids) })
      : [];
    const orgCount = Number((await manager.query<{ count: string }[]>('SELECT count(*) FROM public.organizations'))[0]?.count ?? '0');
    const systemNames = plugins.map(item => item.name);
    const conflictRows = systemNames.length
      ? await manager.getRepository(PluginEntity).find({
          select: { name: true, organization_id: true },
          where: { scope: 'organization', name: In(systemNames) },
        })
      : [];
    const conflictCountByName = new Map<string, number>();
    for (const row of conflictRows) {
      conflictCountByName.set(row.name, (conflictCountByName.get(row.name) ?? 0) + 1);
    }
    await this.identities.requireAdmin(manager, token);
    return plugins.map(plugin => {
      const pluginSubs = subs.filter(item => item.plugin_id === plugin.id);
      const authorizedOrgCount = plugin.distribution_mode === 'all'
        ? Math.max(0, orgCount - (conflictCountByName.get(plugin.name) ?? 0))
        : plugin.distribution_mode === 'selected'
          ? pluginSubs.filter(item => item.authorized).length
          : 0;
      return this.buildRecord(
        plugin,
        packages.filter(item => item.plugin_id === plugin.id),
        { authorizedOrgCount },
      );
    });
  }

  async getSystem(name: string, token: string | undefined): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    return this.identities.write(async manager => {
      await this.identities.requireAdmin(manager, token);
      return this.buildSystemDetail(manager, name);
    });
  }

  async editSystem(
    name: string,
    token: string | undefined,
    value: unknown,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    const patch = metadataInput(value);
    return this.identities.write(async manager => {
      const actor = await this.identities.requireAdmin(manager, token);
      const { plugin, packages } = await this.findScopedPlugin(manager, 'system', null, name);
      const subs = await manager.getRepository(OrganizationPluginSubscriptionEntity).findBy({ plugin_id: plugin.id });
      const authorizedOrgIds = subs.filter(item => item.authorized).map(item => item.organization_id);
      requireEtag(ifMatch, pluginEtag(plugin, null, authorizedOrgIds));
      if (this.applyMetadataPatch(plugin, patch, packages)) {
        plugin.updated_at = new Date();
        await manager.getRepository(PluginEntity).save(plugin);
        await this.identities.audit(manager, 'plugin_updated', requestId, actor.id, undefined, null, { name });
      }
      return this.buildSystemDetail(manager, name);
    });
  }

  async setSystemDistribution(
    name: string,
    token: string | undefined,
    value: unknown,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    const patch = distributionInput(value);
    return this.identities.write(async manager => {
      const actor = await this.identities.requireAdmin(manager, token);
      const { plugin } = await this.findScopedPlugin(manager, 'system', null, name);
      const subRepo = manager.getRepository(OrganizationPluginSubscriptionEntity);
      const existingSubs = await subRepo.findBy({ plugin_id: plugin.id });
      const currentAuthorized = existingSubs.filter(item => item.authorized).map(item => item.organization_id);
      requireEtag(ifMatch, pluginEtag(plugin, null, currentAuthorized));

      if (patch.mode === 'selected' && patch.organization_ids.length > 0) {
        const validOrgs = await manager.query<OrganizationRow[]>(
          'SELECT id, name FROM public.organizations WHERE id = ANY($1::uuid[])',
          [patch.organization_ids],
        );
        if (validOrgs.length !== patch.organization_ids.length) {
          throw new IdentityError(400, 'INVALID_REQUEST');
        }
        const conflicts = await manager.query<{ organization_id: string; name: string }[]>(
          `SELECT p.organization_id, o.name
           FROM public.plugins p
           JOIN public.organizations o ON o.id = p.organization_id
           WHERE p.scope = 'organization' AND p.name = $1 AND p.organization_id = ANY($2::uuid[])`,
          [name, patch.organization_ids],
        );
        if (conflicts.length > 0) {
          throw new PluginError(
            409,
            'PLUGIN_NAME_CONFLICTS_WITH_PRIVATE',
            conflicts.map(item => ({
              code: 'PLUGIN_NAME_CONFLICTS_WITH_PRIVATE',
              path: item.organization_id,
              message: `组织「${item.name}」已存在同名私有插件「${name}」，请先清理后再白名单授权。`,
            })),
          );
        }
      }

      const targetSet = new Set(patch.mode === 'selected' ? patch.organization_ids : []);
      const subByOrg = new Map(existingSubs.map(item => [item.organization_id, item]));
      const now = new Date();
      for (const orgId of targetSet) {
        const existing = subByOrg.get(orgId);
        if (existing) {
          if (!existing.authorized) {
            existing.authorized = true;
            existing.updated_at = now;
            await subRepo.save(existing);
          }
        } else {
          await subRepo.save(subRepo.create({
            organization_id: orgId,
            plugin_id: plugin.id,
            authorized: true,
            enabled: true,
            pinned_version: null,
            featured: null,
            sort_order: null,
            override_display_name: null,
            override_description: null,
            override_category: null,
            override_tags: null,
            override_icon_sha256: null,
            override_icon_ext: null,
            override_icon_mime: null,
            created_at: now,
            updated_at: now,
          }));
        }
      }
      for (const sub of existingSubs) {
        if (sub.authorized && !targetSet.has(sub.organization_id)) {
          sub.authorized = false;
          sub.updated_at = now;
          await subRepo.save(sub);
        }
      }

      plugin.distribution_mode = patch.mode;
      if (patch.mode !== 'disabled' && plugin.publication === 'unpublished') {
        // 共享插件一旦对外开放分发，若已有正式发布版则自动置为 listed。
        const packages = await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: plugin.id });
        if (packages.some(item => item.status === 'published')) plugin.publication = 'listed';
      }
      plugin.updated_at = now;
      await manager.getRepository(PluginEntity).save(plugin);
      await this.identities.audit(manager, 'plugin_distribution_changed', requestId, actor.id, undefined, null, {
        name,
        distribution_mode: patch.mode,
        count: patch.organization_ids.length,
      });
      return this.buildSystemDetail(manager, name);
    });
  }

  async setSystemPublication(
    name: string,
    token: string | undefined,
    value: unknown,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    const listed = publicationInput(value);
    return this.identities.write(async manager => {
      const actor = await this.identities.requireAdmin(manager, token);
      const { plugin, packages } = await this.findScopedPlugin(manager, 'system', null, name);
      const subs = await manager.getRepository(OrganizationPluginSubscriptionEntity).findBy({ plugin_id: plugin.id });
      const authorizedOrgIds = subs.filter(item => item.authorized).map(item => item.organization_id);
      requireEtag(ifMatch, pluginEtag(plugin, null, authorizedOrgIds));
      const wasListed = plugin.publication === 'listed';
      const target = listed ? 'listed' : plugin.publication === 'listed' ? 'deprecated' : plugin.publication;
      if (target !== plugin.publication) {
        const published = packages.filter(row => row.status === 'published');
        if (listed && !(await Promise.all(published.map(row =>
          this.files.check(row.sha256, row.archive_format, Number(row.size_bytes))))).some(Boolean)) {
          throw new PluginError(503, 'PACKAGE_UNAVAILABLE');
        }
        plugin.publication = target;
        plugin.updated_at = new Date();
        await manager.getRepository(PluginEntity).save(plugin);
        await this.identities.audit(manager, 'plugin_publication_changed', requestId, actor.id,
          undefined, null, { name, publication: target });
      }
      return { detail: await this.buildSystemDetail(manager, name), cancel: wasListed && target === 'deprecated' };
    }, result => { if (result.cancel) this.files.cancelDownloads(`system:${name}`); }).then(res => res.detail);
  }

  async uploadIcon(
    scope: PluginScope,
    name: string,
    body: Buffer,
    contentType: string | undefined,
    token: string | undefined,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    const ext = iconExtFromContentType(contentType);
    if (!ext) throw new PluginError(400, 'PLUGIN_ICON_INVALID');
    const checked = validateIcon(`resources/override.${ext}`, body);
    if (!checked.ok) {
      throw new PluginError(checked.code === 'ICON_TOO_LARGE' ? 413 : 400, 'PLUGIN_ICON_INVALID', [
        { code: checked.code, message: checked.message },
      ]);
    }
    const stored = await (async () => {
      // 预校验插件存在性、权限与 ETag，避免 404/412 时提前向 icons/ 目录写入孤儿文件。
      const preManager = this.manager;
      let preOrgId: string | null = null;
      if (scope === 'system') {
        await this.identities.requireAdmin(preManager, token);
      } else {
        preOrgId = (await this.identities.requireOrganizationAdmin(preManager, token)).organizationId;
      }
      const preFound = await this.findScopedPlugin(preManager, scope, preOrgId, name);
      let preAuthorizedOrgIds: string[] | undefined;
      if (scope === 'system') {
        const subs = await preManager.getRepository(OrganizationPluginSubscriptionEntity).findBy({ plugin_id: preFound.plugin.id });
        preAuthorizedOrgIds = subs.filter(item => item.authorized).map(item => item.organization_id);
      }
      requireEtag(ifMatch, pluginEtag(preFound.plugin, null, preAuthorizedOrgIds));
      return this.files.publishIcon({ ...checked.icon, bytes: body });
    })();
    return this.identities.write(async manager => {
      let actorId: number;
      let orgId: string | null = null;
      if (scope === 'system') {
        actorId = (await this.identities.requireAdmin(manager, token)).id;
      } else {
        const auth = await this.identities.requireOrganizationAdmin(manager, token);
        actorId = auth.user.id;
        orgId = auth.organizationId;
      }
      const { plugin } = await this.findScopedPlugin(manager, scope, orgId, name);
      let authorizedOrgIds: string[] | undefined;
      if (scope === 'system') {
        const subs = await manager.getRepository(OrganizationPluginSubscriptionEntity).findBy({ plugin_id: plugin.id });
        authorizedOrgIds = subs.filter(item => item.authorized).map(item => item.organization_id);
      }
      requireEtag(ifMatch, pluginEtag(plugin, null, authorizedOrgIds));
      plugin.override_icon_sha256 = stored.sha256;
      plugin.override_icon_ext = stored.ext;
      plugin.override_icon_mime = stored.mime;
      plugin.updated_at = new Date();
      await manager.getRepository(PluginEntity).save(plugin);
      await this.identities.audit(manager, 'plugin_icon_updated', requestId, actorId, undefined, null, {
        name,
        sha256: stored.sha256,
      }, orgId ?? undefined);
      return scope === 'system'
        ? this.buildSystemDetail(manager, name)
        : this.buildOrganizationDetail(manager, orgId!, name, 'organization');
    });
  }

  async uploadSubscriptionIcon(
    name: string,
    body: Buffer,
    contentType: string | undefined,
    token: string | undefined,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    const ext = iconExtFromContentType(contentType);
    if (!ext) throw new PluginError(400, 'PLUGIN_ICON_INVALID');
    const checked = validateIcon(`resources/override.${ext}`, body);
    if (!checked.ok) {
      throw new PluginError(checked.code === 'ICON_TOO_LARGE' ? 413 : 400, 'PLUGIN_ICON_INVALID', [
        { code: checked.code, message: checked.message },
      ]);
    }
    const stored = await (async () => {
      // 预校验共享插件授权与 ETag，避免 404/412 时提前写入孤儿图标。
      const preManager = this.manager;
      const preAuth = await this.identities.requireOrganizationAdmin(preManager, token);
      const { plugin: prePlugin } = await this.findScopedPlugin(preManager, 'system', null, name);
      const preExisting = await preManager.getRepository(OrganizationPluginSubscriptionEntity).findOneBy({
        organization_id: preAuth.organizationId,
        plugin_id: prePlugin.id,
      });
      if (!this.isSharedAuthorizedForOrg(prePlugin, preExisting)) {
        throw new PluginError(404, 'PLUGIN_NOT_FOUND');
      }
      requireEtag(ifMatch, pluginEtag(prePlugin, preExisting));
      return this.files.publishIcon({ ...checked.icon, bytes: body });
    })();
    return this.identities.write(async manager => {
      const { organizationId, user: actor } = await this.identities.requireOrganizationAdmin(manager, token);
      const { plugin } = await this.findScopedPlugin(manager, 'system', null, name);
      const subRepo = manager.getRepository(OrganizationPluginSubscriptionEntity);
      const existing = await subRepo.findOneBy({ organization_id: organizationId, plugin_id: plugin.id });
      if (!this.isSharedAuthorizedForOrg(plugin, existing)) {
        throw new PluginError(404, 'PLUGIN_NOT_FOUND');
      }
      requireEtag(ifMatch, pluginEtag(plugin, existing));
      const now = new Date();
      const row = existing ?? subRepo.create({
        organization_id: organizationId,
        plugin_id: plugin.id,
        authorized: plugin.distribution_mode === 'selected',
        enabled: true,
        pinned_version: null,
        featured: null,
        sort_order: null,
        override_display_name: null,
        override_description: null,
        override_category: null,
        override_tags: null,
        override_icon_sha256: null,
        override_icon_ext: null,
        override_icon_mime: null,
        created_at: now,
        updated_at: now,
      });
      row.override_icon_sha256 = stored.sha256;
      row.override_icon_ext = stored.ext;
      row.override_icon_mime = stored.mime;
      row.updated_at = now;
      await subRepo.save(row);
      await this.identities.audit(manager, 'plugin_icon_updated', requestId, actor.id, undefined, null, {
        name,
        sha256: stored.sha256,
      }, organizationId);
      return this.buildOrganizationDetail(manager, organizationId, name, 'shared');
    });
  }

  async readIcon(
    access: 'system' | 'organization' | 'member',
    name: string,
    token: string | undefined,
    requestedSha?: string,
    requestedSource?: 'shared' | 'organization',
  ): Promise<{ bytes: Buffer; mime: IconMime; sha256: string }> {
    validPluginName(name);
    if (requestedSha !== undefined && !/^[0-9a-f]{64}$/.test(requestedSha)) {
      throw new IdentityError(400, 'INVALID_REQUEST');
    }
    const manager = this.manager;
    let plugin: PluginEntity | null = null;
    let sub: OrganizationPluginSubscriptionEntity | null = null;

    if (access === 'system') {
      await this.identities.requireAdmin(manager, token);
      plugin = await manager.getRepository(PluginEntity).findOneBy({ scope: 'system', name });
    } else {
      const auth = access === 'member'
        ? await this.identities.requireOrganizationMember(manager, token)
        : await this.identities.requireOrganizationAdmin(manager, token);
      const privatePlugin = await manager.getRepository(PluginEntity).findOneBy({
        scope: 'organization',
        organization_id: auth.organizationId,
        name,
      });
      const sharedPlugin = await manager.getRepository(PluginEntity).findOneBy({ scope: 'system', name });
      const sharedSub = sharedPlugin
        ? await manager.getRepository(OrganizationPluginSubscriptionEntity).findOneBy({
            organization_id: auth.organizationId,
            plugin_id: sharedPlugin.id,
          })
        : null;
      const sharedAuthorized = Boolean(sharedPlugin && this.isSharedAuthorizedForOrg(sharedPlugin, sharedSub));
      if (requestedSource === 'shared') {
        plugin = sharedAuthorized ? sharedPlugin : null;
        sub = sharedSub;
      } else if (requestedSource === 'organization') {
        plugin = privatePlugin;
      } else if (privatePlugin) {
        plugin = privatePlugin;
      } else if (sharedAuthorized) {
        plugin = sharedPlugin;
        sub = sharedSub;
      }
      if (access === 'member' && plugin) {
        if (plugin.publication !== 'listed' || (plugin.scope === 'system' && sub && !sub.enabled)) {
          plugin = null;
        }
      }
    }

    if (!plugin) throw new PluginError(404, 'PLUGIN_ICON_NOT_FOUND');
    const packages = await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: plugin.id });
    const visiblePackages = access === 'member' ? packages.filter(row => row.status === 'published') : packages;
    let targetIcon: { sha256: string; ext: IconExt; mime: IconMime } | undefined;

    if (requestedSha) {
      if (sub?.override_icon_sha256 === requestedSha && sub.override_icon_ext && sub.override_icon_mime) {
        targetIcon = { sha256: requestedSha, ext: sub.override_icon_ext, mime: sub.override_icon_mime };
      } else if (plugin.override_icon_sha256 === requestedSha && plugin.override_icon_ext && plugin.override_icon_mime) {
        targetIcon = { sha256: requestedSha, ext: plugin.override_icon_ext, mime: plugin.override_icon_mime };
      } else {
        const matched = visiblePackages.find(row => row.icon_sha256 === requestedSha && row.icon_ext && row.icon_mime);
        if (matched?.icon_ext && matched.icon_mime) {
          targetIcon = { sha256: requestedSha, ext: matched.icon_ext, mime: matched.icon_mime };
        }
      }
    } else {
      targetIcon = resolveEffectiveMetadata(plugin, visiblePackages, sub).icon;
    }

    if (!targetIcon) throw new PluginError(404, 'PLUGIN_ICON_NOT_FOUND');
    const bytes = await this.files.readIcon(targetIcon.sha256, targetIcon.ext);
    return { bytes, mime: targetIcon.mime, sha256: targetIcon.sha256 };
  }

  // ==================== 组织插件管理与成员运行时 ====================

  /** 管理目录包含私有 + 已授权共享插件；运行时目录只暴露当前组织在架且有正式版本的合并结果。 */
  async list(token: string | undefined, runtime = false): Promise<PluginRecord[]> {
    const manager = this.manager;
    const authorize = runtime
      ? this.identities.requireOrganizationMember.bind(this.identities)
      : this.identities.requireOrganizationAdmin.bind(this.identities);
    const { organizationId } = await authorize(manager, token);

    const privatePlugins = await manager.getRepository(PluginEntity).find({
      where: { scope: 'organization', organization_id: organizationId },
      order: { name: 'ASC' },
    });
    const systemPlugins = await manager.getRepository(PluginEntity).find({
      where: { scope: 'system' },
      order: { name: 'ASC' },
    });
    const subs = await manager.getRepository(OrganizationPluginSubscriptionEntity).findBy({
      organization_id: organizationId,
    });
    const subByPlugin = new Map(subs.map(item => [item.plugin_id, item]));
    const authorizedShared = systemPlugins.filter(item =>
      this.isSharedAuthorizedForOrg(item, subByPlugin.get(item.id)));

    const sharedNames = new Set(authorizedShared.map(item => item.name));
    const privateNames = new Set(privatePlugins.map(item => item.name));
    const allIds = [...privatePlugins.map(item => item.id), ...authorizedShared.map(item => item.id)];
    const packages = allIds.length
      ? await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: In(allIds) })
      : [];
    await authorize(manager, token);

    const records: PluginRecord[] = [];
    for (const plugin of privatePlugins) {
      const pluginPackages = packages.filter(item => item.plugin_id === plugin.id);
      if (runtime) {
        if (plugin.publication !== 'listed') continue;
        const { packages: deliverable } = this.deliverablePackages(pluginPackages);
        if (deliverable.length === 0) continue;
      }
      records.push(this.buildRecord(plugin, pluginPackages, {
        conflictWithShared: sharedNames.has(plugin.name),
        runtimeOnly: runtime,
      }));
    }
    for (const shared of authorizedShared) {
      const sub = subByPlugin.get(shared.id) ?? null;
      const hasPrivateConflict = privateNames.has(shared.name);
      const pluginPackages = packages.filter(item => item.plugin_id === shared.id && item.status !== 'draft');
      if (runtime) {
        if (hasPrivateConflict) continue;
        if (shared.publication !== 'listed') continue;
        if (sub && !sub.enabled) continue;
        const { packages: deliverable } = this.deliverablePackages(pluginPackages, sub?.pinned_version);
        if (deliverable.length === 0) continue;
      }
      records.push(this.buildRecord(shared, pluginPackages, {
        subscription: sub,
        conflictWithShared: hasPrivateConflict,
        runtimeOnly: runtime,
      }));
    }

    records.sort((a, b) => {
      if (a.featured !== b.featured) return a.featured ? -1 : 1;
      if (a.sort_order !== b.sort_order) return b.sort_order - a.sort_order;
      return a.name.localeCompare(b.name);
    });
    return records;
  }

  async get(
    name: string,
    token: string | undefined,
    runtime = false,
    requestedSource?: 'shared' | 'organization',
  ): Promise<{ body: PluginRecord | PluginDetail; etag?: string }> {
    validPluginName(name);
    if (runtime) {
      const manager = this.manager;
      const { organizationId } = await this.identities.requireOrganizationMember(manager, token);
      const resolved = await this.resolveMemberPluginRow(manager, organizationId, name);
      await this.identities.requireOrganizationMember(manager, token);
      const visible = resolved.deliverable ? resolved.packages : [];
      return {
        body: this.buildRecord(resolved.plugin, visible, {
          ...(resolved.plugin.scope === 'system' ? { subscription: resolved.subscription } : {}),
          runtimeOnly: true,
        }),
      };
    }
    return this.identities.write(async manager => {
      const { organizationId } = await this.identities.requireOrganizationAdmin(manager, token);
      return this.buildOrganizationDetail(manager, organizationId, name, requestedSource);
    });
  }

  private async resolveMemberPluginRow(
    manager: EntityManager,
    organizationId: string,
    name: string,
  ): Promise<{
    plugin: PluginEntity;
    packages: PluginPackageEntity[];
    subscription: OrganizationPluginSubscriptionEntity | null;
    deliverable: boolean;
  }> {
    const privatePlugin = await manager.getRepository(PluginEntity).findOneBy({
      scope: 'organization',
      organization_id: organizationId,
      name,
    });
    if (privatePlugin) {
      const packages = await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: privatePlugin.id });
      const { packages: pub } = this.deliverablePackages(packages);
      return {
        plugin: privatePlugin,
        packages: pub,
        subscription: null,
        deliverable: privatePlugin.publication === 'listed' && pub.length > 0,
      };
    }
    const shared = await manager.getRepository(PluginEntity).findOneBy({ scope: 'system', name });
    if (!shared) throw new PluginError(404, 'PLUGIN_NOT_FOUND');
    const sub = await manager.getRepository(OrganizationPluginSubscriptionEntity).findOneBy({
      organization_id: organizationId,
      plugin_id: shared.id,
    });
    if (!this.isSharedAuthorizedForOrg(shared, sub)) throw new PluginError(404, 'PLUGIN_NOT_FOUND');
    const packages = await manager.getRepository(PluginPackageEntity).findBy({ plugin_id: shared.id });
    const { packages: pub } = this.deliverablePackages(packages, sub?.pinned_version);
    const enabled = sub ? sub.enabled : true;
    return {
      plugin: shared,
      packages: pub,
      subscription: sub,
      deliverable: shared.publication === 'listed' && enabled && pub.length > 0,
    };
  }

  private applyMetadataPatch(
    plugin: PluginEntity,
    patch: ReturnType<typeof metadataInput>,
    packages: readonly PluginPackageEntity[],
  ): boolean {
    let changed = false;
    const primary = pickPrimaryPackage(packages);
    if ('display_name' in patch) {
      const next = patch.display_name ?? null;
      if (plugin.override_display_name !== next) {
        plugin.override_display_name = next;
        plugin.display_name = next ?? primary?.manifest.display_name ?? plugin.display_name;
        changed = true;
      }
    }
    if ('description' in patch) {
      const next = patch.description ?? null;
      if (plugin.override_description !== next) {
        plugin.override_description = next;
        plugin.description = next ?? primary?.manifest.description ?? plugin.description;
        changed = true;
      }
    }
    if ('category' in patch && plugin.override_category !== (patch.category ?? null)) {
      plugin.override_category = patch.category ?? null;
      changed = true;
    }
    if ('tags' in patch) {
      const prev = JSON.stringify(plugin.override_tags ?? null);
      const next = JSON.stringify(patch.tags ?? null);
      if (prev !== next) {
        plugin.override_tags = patch.tags ?? null;
        changed = true;
      }
    }
    if (patch.featured !== undefined && plugin.featured !== patch.featured) {
      plugin.featured = patch.featured;
      changed = true;
    }
    if (patch.sort_order !== undefined && plugin.sort_order !== patch.sort_order) {
      plugin.sort_order = patch.sort_order;
      changed = true;
    }
    if (patch.clear_icon_override && plugin.override_icon_sha256 !== null) {
      plugin.override_icon_sha256 = null;
      plugin.override_icon_ext = null;
      plugin.override_icon_mime = null;
      changed = true;
    }
    return changed;
  }

  /** 条件写只针对可编辑元数据；包上传不改变 ETag。 */
  async edit(
    name: string,
    token: string | undefined,
    value: unknown,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    const patch = metadataInput(value);
    return this.identities.write(async manager => {
      const { organizationId, user: actor } = await this.identities.requireOrganizationAdmin(manager, token);
      const { plugin, packages } = await this.findScopedPlugin(manager, 'organization', organizationId, name);
      requireEtag(ifMatch, pluginEtag(plugin));
      if (this.applyMetadataPatch(plugin, patch, packages)) {
        plugin.updated_at = new Date();
        await manager.getRepository(PluginEntity).save(plugin);
        await this.identities.audit(manager, 'plugin_updated', requestId, actor.id, undefined, null, { name }, organizationId);
      }
      return this.buildOrganizationDetail(manager, organizationId, name, 'organization');
    });
  }

  /** 组织管理员配置本组织对某个平台共享插件的启停、版本锁定与轻运营覆写。 */
  async updateSubscription(
    name: string,
    token: string | undefined,
    value: unknown,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    const patch = subscriptionInput(value);
    return this.identities.write(async manager => {
      const { organizationId, user: actor } = await this.identities.requireOrganizationAdmin(manager, token);
      const { plugin, packages } = await this.findScopedPlugin(manager, 'system', null, name);
      const subRepo = manager.getRepository(OrganizationPluginSubscriptionEntity);
      const existing = await subRepo.findOneBy({ organization_id: organizationId, plugin_id: plugin.id });
      if (!this.isSharedAuthorizedForOrg(plugin, existing)) {
        throw new PluginError(404, 'PLUGIN_NOT_FOUND');
      }
      requireEtag(ifMatch, pluginEtag(plugin, existing));
      if (patch.pinned_version !== null) {
        const targetPkg = packages.find(row => row.version === patch.pinned_version && row.status === 'published');
        if (!targetPkg) throw new PluginError(409, 'PLUGIN_VERSION_NOT_FOUND');
      }
      const now = new Date();
      const wasEnabled = existing ? existing.enabled : true;
      const row = existing ?? subRepo.create({
        organization_id: organizationId,
        plugin_id: plugin.id,
        authorized: plugin.distribution_mode === 'selected',
        enabled: true,
        pinned_version: null,
        featured: null,
        sort_order: null,
        override_display_name: null,
        override_description: null,
        override_category: null,
        override_tags: null,
        override_icon_sha256: null,
        override_icon_ext: null,
        override_icon_mime: null,
        created_at: now,
        updated_at: now,
      });
      row.enabled = patch.enabled;
      row.pinned_version = patch.pinned_version;
      row.featured = patch.featured;
      row.sort_order = patch.sort_order;
      row.override_display_name = patch.override_display_name;
      row.override_description = patch.override_description;
      if ('override_category' in patch) row.override_category = patch.override_category ?? null;
      if ('override_tags' in patch) row.override_tags = patch.override_tags ?? null;
      if (patch.clear_icon_override) {
        row.override_icon_sha256 = null;
        row.override_icon_ext = null;
        row.override_icon_mime = null;
      }
      row.updated_at = now;
      await subRepo.save(row);
      await this.identities.audit(manager, 'plugin_subscription_updated', requestId, actor.id, undefined, null, {
        name,
        enabled: patch.enabled,
        ...(patch.pinned_version ? { version: patch.pinned_version } : {}),
      }, organizationId);
      return {
        detail: await this.buildOrganizationDetail(manager, organizationId, name, 'shared'),
        cancel: wasEnabled && !patch.enabled,
        organizationId,
      };
    }, result => {
      if (result.cancel) this.files.cancelDownloads(`system:${name}:org:${result.organizationId}`);
    }).then(res => res.detail);
  }

  /** 下架在事务提交后取消在途下载；重复目标状态不重写或审计。 */
  async setPublication(
    name: string,
    token: string | undefined,
    value: unknown,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    const listed = publicationInput(value);
    return this.identities.write(async manager => {
      const { organizationId, user: actor } = await this.identities.requireOrganizationAdmin(manager, token);
      const { plugin, packages } = await this.findScopedPlugin(manager, 'organization', organizationId, name);
      requireEtag(ifMatch, pluginEtag(plugin));
      const wasListed = plugin.publication === 'listed';
      const target = listed ? 'listed' : plugin.publication === 'listed' ? 'deprecated' : plugin.publication;
      if (target !== plugin.publication) {
        const published = packages.filter(row => row.status === 'published');
        if (listed && !(await Promise.all(published.map(row =>
          this.files.check(row.sha256, row.archive_format, Number(row.size_bytes))))).some(Boolean))
          throw new PluginError(503, 'PACKAGE_UNAVAILABLE');
        plugin.publication = target;
        plugin.updated_at = new Date();
        await manager.getRepository(PluginEntity).save(plugin);
        await this.identities.audit(manager, 'plugin_publication_changed', requestId, actor.id,
          undefined, null, { name, publication: target }, organizationId);
      }
      return {
        detail: await this.buildOrganizationDetail(manager, organizationId, name, 'organization'),
        organizationId,
        cancel: wasListed && target === 'deprecated',
      };
    }, result => { if (result.cancel) this.files.cancelDownloads(`${result.organizationId}:${name}`); })
      .then(res => res.detail);
  }

  // ==================== 版本三态治理、发布前预检与受控清理 ====================

  async preflightVersion(
    scope: PluginScope,
    name: string,
    version: string,
    token: string | undefined,
  ): Promise<PluginPreflightReport> {
    validPluginName(name);
    versionParts(version);
    const manager = this.manager;
    let orgId: string | null = null;
    if (scope === 'system') {
      await this.identities.requireAdmin(manager, token);
    } else {
      orgId = (await this.identities.requireOrganizationAdmin(manager, token)).organizationId;
    }
    const { packages } = await this.findScopedPlugin(manager, scope, orgId, name);
    const target = packages.find(row => row.version === version);
    if (!target) throw new PluginError(404, 'PLUGIN_VERSION_NOT_FOUND');
    const dependents = await this.queryDependentAgents(manager, name, orgId ?? undefined);
    return buildPreflightReport(target, packages, dependents);
  }

  async setVersionStatus(
    scope: PluginScope,
    name: string,
    version: string,
    value: unknown,
    token: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    versionParts(version);
    const nextStatus = versionStatusInput(value);
    return this.identities.write(async manager => {
      const actor = await this.resolveWriter(manager, token, scope, { pluginName: name, requirePublish: true });
      const { plugin, packages } = await this.findScopedPlugin(manager, scope, actor.organizationId, name);
      const pkg = packages.find(row => row.version === version);
      if (!pkg) throw new PluginError(404, 'PLUGIN_VERSION_NOT_FOUND');
      const prevStatus = pkg.status;
      if (prevStatus !== nextStatus) {
        if (nextStatus === 'published') {
          if (!(await this.files.check(pkg.sha256, pkg.archive_format, Number(pkg.size_bytes)))) {
            throw new PluginError(503, 'PACKAGE_UNAVAILABLE');
          }
          pkg.status = 'published';
          pkg.published_at = new Date();
          pkg.yanked_at = null;
          // 首次正式发布任意版本时自动将插件标为 listed（已显式 deprecated 的不自动复活），
          // 并在未设置覆写时同步基准显示名与说明。
          let pluginDirty = false;
          if (plugin.publication === 'unpublished') {
            plugin.publication = 'listed';
            pluginDirty = true;
          }
          const latestPublished = pickPrimaryPackage(packages);
          if (latestPublished && latestPublished.version === pkg.version) {
            if (plugin.override_display_name === null && plugin.display_name !== pkg.manifest.display_name) {
              plugin.display_name = pkg.manifest.display_name;
              pluginDirty = true;
            }
            if (plugin.override_description === null && plugin.description !== pkg.manifest.description) {
              plugin.description = pkg.manifest.description;
              pluginDirty = true;
            }
          }
          if (pluginDirty) {
            plugin.updated_at = new Date();
            await manager.getRepository(PluginEntity).save(plugin);
          }
        } else {
          if (prevStatus === 'draft') throw new PluginError(409, 'PLUGIN_VERSION_STATE_INVALID');
          pkg.status = 'yanked';
          pkg.yanked_at = new Date();
          // 若撤回的是最高版本且未设覆写，同步基准显示名与说明回退至剩余主版本。
          const fallbackPrimary = pickPrimaryPackage(packages);
          if (fallbackPrimary) {
            let pluginDirty = false;
            if (plugin.override_display_name === null && plugin.display_name !== fallbackPrimary.manifest.display_name) {
              plugin.display_name = fallbackPrimary.manifest.display_name;
              pluginDirty = true;
            }
            if (plugin.override_description === null && plugin.description !== fallbackPrimary.manifest.description) {
              plugin.description = fallbackPrimary.manifest.description;
              pluginDirty = true;
            }
            if (pluginDirty) {
              plugin.updated_at = new Date();
              await manager.getRepository(PluginEntity).save(plugin);
            }
          }
        }
        pkg.updated_at = new Date();
        await manager.getRepository(PluginPackageEntity).save(pkg);
        if (actor.publishToken) {
          actor.publishToken.last_used_at = new Date();
          await manager.getRepository(PluginPublishTokenEntity).save(actor.publishToken);
        }
        await this.identities.audit(manager, 'plugin_version_status_changed', requestId, actor.actorUserId,
          undefined, null, { name, version, version_status: nextStatus }, actor.organizationId ?? undefined);
      }
      const detail = scope === 'system'
        ? await this.buildSystemDetail(manager, name)
        : await this.buildOrganizationDetail(manager, actor.organizationId!, name, 'organization');
      return {
        detail,
        cancelKey: prevStatus === 'published' && nextStatus === 'yanked'
          ? `${scope === 'system' ? 'system' : actor.organizationId}:${name}`
          : undefined,
      };
    }, result => { if (result.cancelKey) this.files.cancelDownloads(result.cancelKey); }).then(res => res.detail);
  }

  async deleteVersion(
    scope: PluginScope,
    name: string,
    version: string,
    token: string | undefined,
    requestId: string,
  ): Promise<{ body: PluginDetail; etag: string }> {
    validPluginName(name);
    versionParts(version);
    return this.identities.write(async manager => {
      const actor = await this.resolveWriter(manager, token, scope, { pluginName: name });
      const { plugin, packages } = await this.findScopedPlugin(manager, scope, actor.organizationId, name);
      const pkg = packages.find(row => row.version === version);
      if (!pkg) throw new PluginError(404, 'PLUGIN_VERSION_NOT_FOUND');
      if (pkg.status === 'published') {
        throw new PluginError(409, 'PLUGIN_VERSION_STATE_INVALID');
      }
      if (scope === 'system') {
        const pinned = await manager.getRepository(OrganizationPluginSubscriptionEntity).findOneBy({
          plugin_id: plugin.id,
          pinned_version: version,
        });
        if (pinned) throw new PluginError(409, 'PLUGIN_DELETE_BLOCKED');
      }
      await manager.getRepository(PluginPackageEntity).remove(pkg);
      await this.identities.audit(manager, 'plugin_version_deleted', requestId, actor.actorUserId,
        undefined, null, { name, version }, actor.organizationId ?? undefined);
      return scope === 'system'
        ? this.buildSystemDetail(manager, name)
        : this.buildOrganizationDetail(manager, actor.organizationId!, name, 'organization');
    });
  }

  async deletePlugin(
    scope: PluginScope,
    name: string,
    token: string | undefined,
    ifMatch: string | undefined,
    requestId: string,
  ): Promise<void> {
    validPluginName(name);
    await this.identities.write(async manager => {
      const actor = await this.resolveWriter(manager, token, scope, { pluginName: name });
      const { plugin, packages } = await this.findScopedPlugin(manager, scope, actor.organizationId, name);
      let authorizedOrgIds: string[] | undefined;
      if (scope === 'system') {
        const subs = await manager.getRepository(OrganizationPluginSubscriptionEntity).findBy({ plugin_id: plugin.id });
        authorizedOrgIds = subs.filter(item => item.authorized).map(item => item.organization_id);
        if (plugin.distribution_mode !== 'disabled' && packages.some(row => row.status === 'published')) {
          throw new PluginError(409, 'PLUGIN_DELETE_BLOCKED');
        }
      }
      requireEtag(ifMatch, pluginEtag(plugin, null, authorizedOrgIds));
      const dependents = await this.queryDependentAgents(manager, name, actor.organizationId ?? undefined);
      if (dependents.length > 0) {
        throw new PluginError(409, 'PLUGIN_DELETE_BLOCKED');
      }
      await manager.getRepository(PluginEntity).remove(plugin);
      await this.identities.audit(manager, 'plugin_deleted', requestId, actor.actorUserId,
        undefined, null, { name }, actor.organizationId ?? undefined);
    });
  }

  /** 受控孤儿物理包与图标 GC（仅系统管理员可触发，避开活跃传输与 24h 宽限期）。 */
  async runGarbageCollection(token: string | undefined, requestId: string): Promise<PluginGcResult> {
    const manager = this.manager;
    const actor = await this.identities.requireAdmin(manager, token);
    const packages = await manager.getRepository(PluginPackageEntity).find({
      select: { sha256: true, archive_format: true, icon_sha256: true, icon_ext: true },
    });
    const plugins = await manager.getRepository(PluginEntity).find({
      select: { override_icon_sha256: true, override_icon_ext: true },
    });
    const subscriptions = await manager.getRepository(OrganizationPluginSubscriptionEntity).find({
      select: { override_icon_sha256: true, override_icon_ext: true },
    });
    const refPackages = new Set<string>();
    const refIcons = new Set<string>();
    for (const pkg of packages) {
      refPackages.add(`${pkg.sha256}.${pkg.archive_format === 'zip' ? 'zip' : 'tar.gz'}`);
      if (pkg.icon_sha256 && pkg.icon_ext) refIcons.add(`${pkg.icon_sha256}.${pkg.icon_ext}`);
    }
    for (const plugin of plugins) {
      if (plugin.override_icon_sha256 && plugin.override_icon_ext) {
        refIcons.add(`${plugin.override_icon_sha256}.${plugin.override_icon_ext}`);
      }
    }
    for (const sub of subscriptions) {
      if (sub.override_icon_sha256 && sub.override_icon_ext) {
        refIcons.add(`${sub.override_icon_sha256}.${sub.override_icon_ext}`);
      }
    }
    const result = await this.files.garbageCollect(refPackages, refIcons);
    await this.identities.write(async tx => {
      await this.identities.requireAdmin(tx, token);
      await this.identities.audit(tx, 'plugin_storage_gc', requestId, actor.id, undefined, null, {
        count: result.removedPackages + result.removedIcons,
      });
    });
    return {
      removed_packages: result.removedPackages,
      removed_icons: result.removedIcons,
      freed_bytes: result.freedBytes,
    };
  }

  // ==================== 运行时解析与下载 ====================

  async resolve(name: string, token: string | undefined, value: unknown): Promise<PluginResolution> {
    validPluginName(name);
    const input = resolveInput(value);
    const manager = this.manager;
    const { organizationId } = await this.identities.requireOrganizationMember(manager, token);
    const resolved = await this.resolveMemberPluginRow(manager, organizationId, name);
    this.requireListed(resolved.plugin, resolved.subscription);
    if (resolved.subscription?.pinned_version && resolved.packages.length === 0) {
      throw new PluginError(409, 'PLUGIN_PINNED_VERSION_UNAVAILABLE');
    }
    if (resolved.packages.length === 0) {
      throw new PluginError(409, 'PLUGIN_UNPUBLISHED');
    }
    const selected = await choosePackage(resolved.packages, input, row =>
      this.files.check(row.sha256, row.archive_format, Number(row.size_bytes)));
    await this.identities.requireOrganizationMember(manager, token);
    return {
      package: { name, ...packageSummary(selected) },
      update_available: Boolean(input.installed_version &&
        compareVersions(selected.version, input.installed_version) > 0),
    };
  }

  private requireListed(plugin: PluginEntity, subscription?: OrganizationPluginSubscriptionEntity | null): void {
    if (plugin.scope === 'system' && subscription && !subscription.enabled) {
      throw new PluginError(410, 'PLUGIN_DEPRECATED');
    }
    if (plugin.publication === 'unpublished') throw new PluginError(409, 'PLUGIN_UNPUBLISHED');
    if (plugin.publication === 'deprecated') throw new PluginError(410, 'PLUGIN_DEPRECATED');
  }

  /** 短串行段固定当前 SHA 与文件句柄；HTTP 传输在事务提交后进行。 */
  async download(
    name: string,
    version: string,
    token: string | undefined,
    ifMatch: string | undefined,
    adminScope?: PluginScope,
    requestedSource?: 'shared' | 'organization',
  ): Promise<{ stream: Readable; package: PluginPackageEntity }> {
    validPluginName(name);
    versionParts(version);
    let admitted: Readable | undefined;
    try {
      return await this.identities.write(async manager => {
        let cancelKey: string;
        let row: PluginPackageEntity | null;
        let session: Awaited<ReturnType<IdentityService['requireOrganizationMember']>>['session'] | undefined;
        if (adminScope) {
          if (adminScope === 'system') {
            await this.identities.requireAdmin(manager, token);
            cancelKey = `system:${name}`;
            const { plugin } = await this.findScopedPlugin(manager, 'system', null, name);
            row = await manager.getRepository(PluginPackageEntity).findOneBy({ plugin_id: plugin.id, version });
          } else {
            const auth = await this.identities.requireOrganizationAdmin(manager, token);
            const orgId = auth.organizationId;
            if (requestedSource === 'shared') {
              const { plugin } = await this.findScopedPlugin(manager, 'system', null, name);
              const sub = await manager.getRepository(OrganizationPluginSubscriptionEntity).findOneBy({
                organization_id: orgId,
                plugin_id: plugin.id,
              });
              if (!this.isSharedAuthorizedForOrg(plugin, sub)) throw new PluginError(404, 'PLUGIN_NOT_FOUND');
              cancelKey = `system:${name}:org:${orgId}`;
              row = await manager.getRepository(PluginPackageEntity).findOneBy({ plugin_id: plugin.id, version });
              if (row && row.status === 'draft') row = null;
            } else {
              cancelKey = `${orgId}:${name}`;
              const { plugin } = await this.findScopedPlugin(manager, 'organization', orgId, name);
              row = await manager.getRepository(PluginPackageEntity).findOneBy({ plugin_id: plugin.id, version });
            }
          }
        } else {
          const auth = await this.identities.requireOrganizationMember(manager, token);
          session = auth.session;
          const resolved = await this.resolveMemberPluginRow(manager, auth.organizationId, name);
          this.requireListed(resolved.plugin, resolved.subscription);
          row = resolved.packages.find(item => item.version === version) ?? null;
          cancelKey = resolved.plugin.scope === 'system'
            ? `system:${name}:org:${auth.organizationId}`
            : `${auth.organizationId}:${name}`;
        }
        if (!row) throw new IdentityError(404, 'PACKAGE_NOT_FOUND');
        requireEtag(ifMatch, `"${row.sha256}"`);
        admitted = await this.files.openDownload(cancelKey, row.sha256, row.archive_format, Number(row.size_bytes));
        const stream = admitted;
        if (session) {
          const unsubscribe = this.identities.onSessionRevoked(revoked => {
            if (revoked === session) stream.destroy();
          });
          stream.once('close', unsubscribe);
          await this.identities.requireOrganizationMember(manager, token);
        }
        return { stream, package: row };
      });
    } catch (error) {
      admitted?.destroy();
      if (error instanceof PluginError && error.code === 'CONFIG_CHANGED')
        throw new PluginError(412, 'PACKAGE_CHANGED');
      throw error;
    }
  }

  // ==================== 包上传（支持管理员 JWT 与受限 Publish Token） ====================

  async upload(
    body: Readable,
    format: PreparedPackage['format'],
    token: string | undefined,
    requestId: string,
    clientSignal?: AbortSignal,
    options: { scope?: PluginScope; autoPublish?: boolean } = {},
  ): Promise<PackageUploadResult> {
    const scope: PluginScope = options.scope ?? 'organization';
    const autoPublish = options.autoPublish === true;
    const preAuth = await this.resolveWriter(this.manager, token, scope, { requirePublish: autoPublish });
    try {
      return await this.files.run(async signal => {
        const prepared = await this.files.receive(body, format, signal);
        if (signal.aborted) {
          await unlink(prepared.staged).catch(() => undefined);
          throw signal.reason;
        }
        // 在正式发布字节到 packages/ 与 icons/ 前先校验受限 Publish Token 白名单，避免越权上传留下孤儿文件。
        if (preAuth.publishToken && !matchesAllowedPlugin(preAuth.publishToken.allowed_plugins, prepared.manifest.name)) {
          await unlink(prepared.staged).catch(() => undefined);
          throw new PluginError(403, 'PUBLISH_TOKEN_SCOPE_DENIED');
        }
        await this.files.publish(prepared);
        if (signal.aborted) throw signal.reason;
        try {
          return await this.identities.write(async manager => {
            if (signal.aborted) throw signal.reason;
            const actor = await this.resolveWriter(manager, token, scope, {
              pluginName: prepared.manifest.name,
              requirePublish: autoPublish,
            });
            if (signal.aborted) throw signal.reason;
            const pluginRepo = manager.getRepository(PluginEntity);
            const packageRepo = manager.getRepository(PluginPackageEntity);

            let plugin = scope === 'system'
              ? await pluginRepo.findOneBy({ scope: 'system', name: prepared.manifest.name })
              : await pluginRepo.findOneBy({ scope: 'organization', organization_id: actor.organizationId!, name: prepared.manifest.name });

            // 组织上传新私有插件时，禁止与当前已授权给本组织的平台共享插件重名。
            if (!plugin && scope === 'organization') {
              const shared = await pluginRepo.findOneBy({ scope: 'system', name: prepared.manifest.name });
              if (shared) {
                const sub = await manager.getRepository(OrganizationPluginSubscriptionEntity).findOneBy({
                  organization_id: actor.organizationId!,
                  plugin_id: shared.id,
                });
                if (this.isSharedAuthorizedForOrg(shared, sub)) {
                  throw new PluginError(409, 'PLUGIN_NAME_CONFLICTS_WITH_SHARED');
                }
              }
            }

            const now = new Date();
            if (!plugin) {
              plugin = pluginRepo.create({
                scope,
                organization_id: actor.organizationId,
                name: prepared.manifest.name,
                display_name: prepared.manifest.display_name,
                description: prepared.manifest.description,
                publication: autoPublish ? 'listed' : 'unpublished',
                override_display_name: null,
                override_description: null,
                override_category: null,
                override_tags: null,
                override_icon_sha256: null,
                override_icon_ext: null,
                override_icon_mime: null,
                featured: false,
                sort_order: 0,
                distribution_mode: 'disabled',
                created_at: now,
                updated_at: now,
              });
              await pluginRepo.save(plugin);
            } else if (autoPublish) {
              // 仅在直接发布时才同步基准副本与上架状态；草稿上传不改写 plugins 列，避免破坏管理员编辑 ETag。
              let metaChanged = false;
              if (plugin.override_display_name === null && plugin.display_name !== prepared.manifest.display_name) {
                plugin.display_name = prepared.manifest.display_name;
                metaChanged = true;
              }
              if (plugin.override_description === null && plugin.description !== prepared.manifest.description) {
                plugin.description = prepared.manifest.description;
                metaChanged = true;
              }
              if (plugin.publication === 'unpublished') {
                plugin.publication = 'listed';
                metaChanged = true;
              }
              if (metaChanged) {
                plugin.updated_at = now;
                await pluginRepo.save(plugin);
              }
            }

            const existing = await packageRepo.findOneBy({
              plugin_id: plugin.id,
              version: prepared.manifest.version,
            });
            if (existing && existing.sha256 !== prepared.sha256 && existing.status !== 'draft') {
              throw new PluginError(409, 'PLUGIN_VERSION_IMMUTABLE');
            }
            const result = existing ? (existing.sha256 === prepared.sha256 ? 'unchanged' : 'replaced') : 'created';
            let finalStatus = existing?.status ?? (autoPublish ? 'published' : 'draft');

            if (result !== 'unchanged') {
              finalStatus = autoPublish ? 'published' : 'draft';
              await packageRepo.save(packageRepo.create({
                plugin_id: plugin.id,
                organization_id: actor.organizationId,
                plugin_name: prepared.manifest.name,
                version: prepared.manifest.version,
                manifest: prepared.manifest,
                archive_format: prepared.format,
                sha256: prepared.sha256,
                size_bytes: String(prepared.size),
                status: finalStatus,
                published_at: finalStatus === 'published' ? now : null,
                yanked_at: null,
                icon_sha256: prepared.icon?.sha256 ?? null,
                icon_ext: prepared.icon?.ext ?? null,
                icon_mime: prepared.icon?.mime ?? null,
                created_at: existing?.created_at ?? now,
                updated_at: now,
              }));
            } else if (autoPublish && existing && existing.status === 'draft') {
              existing.status = 'published';
              existing.published_at = now;
              existing.updated_at = now;
              finalStatus = 'published';
              await packageRepo.save(existing);
            }

            if (actor.publishToken) {
              actor.publishToken.last_used_at = now;
              await manager.getRepository(PluginPublishTokenEntity).save(actor.publishToken);
            }
            if (signal.aborted) throw signal.reason;
            await this.identities.audit(manager, 'plugin_package_uploaded', requestId, actor.actorUserId, undefined, null, {
              name: prepared.manifest.name,
              version: prepared.manifest.version,
              platforms: prepared.manifest.platforms,
              result,
              sha256: prepared.sha256,
              previous_sha256: result === 'replaced' ? existing!.sha256 : undefined,
            }, actor.organizationId ?? undefined);
            if (signal.aborted) throw signal.reason;
            return {
              name: prepared.manifest.name,
              version: prepared.manifest.version,
              platforms: prepared.manifest.platforms,
              archive_format: prepared.format,
              sha256: prepared.sha256,
              size_bytes: prepared.size,
              result,
              status: finalStatus,
              ...(prepared.icon ? { icon_sha256: prepared.icon.sha256 } : {}),
            };
          });
        } catch (error) {
          if (!(error instanceof IdentityError || error instanceof PluginError))
            throw new PluginError(503, 'PACKAGE_RESULT_UNKNOWN');
          throw error;
        }
      }, clientSignal);
    } catch (error) {
      if (error instanceof PluginError && error.code === 'PACKAGE_BUSY') body.destroy();
      if (error instanceof PluginError && error.status < 500 && this.source?.isInitialized) {
        await this.identities.audit(this.source.manager, 'plugin_package_uploaded', requestId,
          preAuth.actorUserId, error.code, null, {}, preAuth.organizationId ?? undefined);
      }
      throw error;
    }
  }

  /** 供管理员或发布脚本在上传回包丢失后核对当前 SHA。 */
  async current(name: string, version: string, token?: string, scope: PluginScope = 'organization'): Promise<PackageCurrent> {
    if (!pluginName.test(name) || !/^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)$/.test(version))
      throw new IdentityError(400, 'INVALID_REQUEST');
    const manager = this.manager;
    const actor = await this.resolveWriter(manager, token, scope, { pluginName: name });
    const { plugin } = await this.findScopedPlugin(manager, scope, actor.organizationId, name);
    const row = await manager.getRepository(PluginPackageEntity).findOneBy({ plugin_id: plugin.id, version });
    if (!row) throw new IdentityError(404, 'PACKAGE_NOT_FOUND');
    if (!(await this.files.check(row.sha256, row.archive_format, Number(row.size_bytes))))
      throw new PluginError(503, 'PACKAGE_UNAVAILABLE');
    return {
      name,
      version,
      platforms: row.manifest.platforms,
      archive_format: row.archive_format,
      sha256: row.sha256,
      size_bytes: Number(row.size_bytes),
      status: row.status,
    };
  }

  // ==================== F04 受限发布凭据（Publish Tokens） ====================

  private projectPublishToken(row: PluginPublishTokenEntity): PluginPublishTokenRecord {
    return {
      id: row.id,
      scope: row.scope,
      name: row.name,
      token_prefix: row.token_prefix,
      allowed_plugins: row.allowed_plugins,
      allow_publish: row.allow_publish,
      expires_at: row.expires_at ? row.expires_at.toISOString() : null,
      revoked_at: row.revoked_at ? row.revoked_at.toISOString() : null,
      last_used_at: row.last_used_at ? row.last_used_at.toISOString() : null,
      created_at: row.created_at.toISOString(),
    };
  }

  async listPublishTokens(scope: PluginScope, token: string | undefined): Promise<PluginPublishTokenRecord[]> {
    const manager = this.manager;
    let orgId: string | null = null;
    if (scope === 'system') await this.identities.requireAdmin(manager, token);
    else orgId = (await this.identities.requireOrganizationAdmin(manager, token)).organizationId;
    const rows = await manager.getRepository(PluginPublishTokenEntity).find({
      where: scope === 'system' ? { scope: 'system' } : { scope: 'organization', organization_id: orgId! },
      order: { created_at: 'DESC' },
    });
    return rows.map(row => this.projectPublishToken(row));
  }

  async createPublishToken(
    scope: PluginScope,
    value: unknown,
    token: string | undefined,
    requestId: string,
  ): Promise<PluginPublishTokenCreated> {
    const input = publishTokenInput(value);
    const plaintext = `mpt_${randomBytes(32).toString('hex')}`;
    const tokenHash = sha256Hex(plaintext);
    const tokenPrefix = plaintext.slice(0, 12);
    return this.identities.write(async manager => {
      let actorId: number;
      let orgId: string | null = null;
      if (scope === 'system') {
        actorId = (await this.identities.requireAdmin(manager, token)).id;
      } else {
        const auth = await this.identities.requireOrganizationAdmin(manager, token);
        actorId = auth.user.id;
        orgId = auth.organizationId;
      }
      const now = new Date();
      const expiresAt = input.expires_in_days
        ? new Date(now.getTime() + input.expires_in_days * 24 * 60 * 60 * 1000)
        : null;
      const repo = manager.getRepository(PluginPublishTokenEntity);
      const saved = await repo.save(repo.create({
        scope,
        organization_id: orgId,
        name: input.name,
        token_prefix: tokenPrefix,
        token_hash: tokenHash,
        allowed_plugins: input.allowed_plugins,
        allow_publish: input.allow_publish,
        created_by_user_id: String(actorId),
        expires_at: expiresAt,
        revoked_at: null,
        last_used_at: null,
        created_at: now,
      }));
      await this.identities.audit(manager, 'plugin_publish_token_created', requestId, actorId, undefined, null, {
        name: input.name,
      }, orgId ?? undefined);
      return { ...this.projectPublishToken(saved), token: plaintext };
    });
  }

  async revokePublishToken(
    scope: PluginScope,
    id: string,
    token: string | undefined,
    requestId: string,
  ): Promise<void> {
    if (!uuidPattern.test(id)) throw new IdentityError(400, 'INVALID_REQUEST');
    await this.identities.write(async manager => {
      let actorId: number;
      let orgId: string | null = null;
      if (scope === 'system') {
        actorId = (await this.identities.requireAdmin(manager, token)).id;
      } else {
        const auth = await this.identities.requireOrganizationAdmin(manager, token);
        actorId = auth.user.id;
        orgId = auth.organizationId;
      }
      const repo = manager.getRepository(PluginPublishTokenEntity);
      const row = scope === 'system'
        ? await repo.findOneBy({ id, scope: 'system' })
        : await repo.findOneBy({ id, scope: 'organization', organization_id: orgId! });
      if (!row) throw new PluginError(404, 'PUBLISH_TOKEN_NOT_FOUND');
      if (row.revoked_at === null) {
        row.revoked_at = new Date();
        await repo.save(row);
        await this.identities.audit(manager, 'plugin_publish_token_revoked', requestId, actorId, undefined, null, {
          name: row.name,
        }, orgId ?? undefined);
      }
    });
  }
}
