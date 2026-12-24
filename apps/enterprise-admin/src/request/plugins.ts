import * as sdk from './openapi/sdk.gen';
import type {
  PackageUploadResult,
  PluginDescriptionInput,
  PluginDistributionInput,
  PluginPublishTokenCreateInput,
  PluginSubscriptionInput,
  PluginVersionStatusInput,
} from './openapi';

export type PluginAdminScope = 'system' | 'organization';

const options = (token: string, signal?: AbortSignal) => ({
  headers: { Authorization: `Bearer ${token}` },
  signal,
  throwOnError: true as const,
});

function readEtag(headers: Record<string, unknown>): string | undefined {
  const value: unknown = headers['etag'];
  return typeof value === 'string' ? value : undefined;
}

/** 包上传只传原 File；进度是请求字节，不等于中心校验或数据库发布完成。 */
export const pluginApi = {
  list: async (token: string, signal: AbortSignal, scope: PluginAdminScope = 'organization') =>
    scope === 'system'
      ? (await sdk.listSystemPlugins(options(token, signal))).data
      : (await sdk.listPlugins(options(token, signal))).data,

  get: async (
    token: string,
    name: string,
    signal?: AbortSignal,
    scope: PluginAdminScope = 'organization',
    source?: 'shared' | 'organization',
  ) => {
    const response =
      scope === 'system'
        ? await sdk.getSystemPlugin({ ...options(token, signal), path: { name } })
        : await sdk.getPlugin({ ...options(token, signal), path: { name }, query: source ? { source } : undefined });
    return { detail: response.data, etag: readEtag(response.headers) };
  },

  edit: async (
    token: string,
    name: string,
    body: PluginDescriptionInput,
    etag: string,
    scope: PluginAdminScope = 'organization',
  ) =>
    scope === 'system'
      ? (
          await sdk.updateSystemPlugin({
            ...options(token),
            path: { name },
            body,
            headers: { ...options(token).headers, 'If-Match': etag },
          })
        ).data
      : (
          await sdk.updatePlugin({
            ...options(token),
            path: { name },
            body,
            headers: { ...options(token).headers, 'If-Match': etag },
          })
        ).data,

  uploadIcon: async (
    token: string,
    name: string,
    file: File,
    etag: string,
    scope: PluginAdminScope = 'organization',
  ) => {
    const ext = file.name.toLowerCase();
    const contentType = ext.endsWith('.svg') ? 'image/svg+xml' : ext.endsWith('.webp') ? 'image/webp' : 'image/png';
    const config = {
      ...options(token),
      path: { name },
      body: file,
      headers: { ...options(token).headers, 'Content-Type': contentType, 'If-Match': etag },
    };
    return scope === 'system'
      ? (await sdk.uploadSystemPluginIcon(config)).data
      : (await sdk.uploadPluginIcon(config)).data;
  },

  uploadSubscriptionIcon: async (token: string, name: string, file: File, etag: string) => {
    const ext = file.name.toLowerCase();
    const contentType = ext.endsWith('.svg') ? 'image/svg+xml' : ext.endsWith('.webp') ? 'image/webp' : 'image/png';
    return (
      await sdk.uploadPluginSubscriptionIcon({
        ...options(token),
        path: { name },
        body: file,
        headers: { ...options(token).headers, 'Content-Type': contentType, 'If-Match': etag },
      })
    ).data;
  },

  fetchIconBlob: async (
    token: string,
    name: string,
    scope: PluginAdminScope,
    sha?: string,
    source?: 'shared' | 'organization',
    signal?: AbortSignal,
  ): Promise<Blob> => {
    const response =
      scope === 'system'
        ? await sdk.getSystemPluginIcon({
            ...options(token, signal),
            path: { name },
            query: sha ? { sha } : undefined,
            responseType: 'blob',
          })
        : await sdk.getPluginIcon({
            ...options(token, signal),
            path: { name },
            query: { ...(sha ? { sha } : {}), ...(source ? { source } : {}) },
            responseType: 'blob',
          });
    return response.data as unknown as Blob;
  },

  publication: async (
    token: string,
    name: string,
    listed: boolean,
    etag: string,
    scope: PluginAdminScope = 'organization',
  ) =>
    scope === 'system'
      ? (
          await sdk.setSystemPluginPublication({
            ...options(token),
            path: { name },
            body: { listed },
            headers: { ...options(token).headers, 'If-Match': etag },
          })
        ).data
      : (
          await sdk.setPluginPublication({
            ...options(token),
            path: { name },
            body: { listed },
            headers: { ...options(token).headers, 'If-Match': etag },
          })
        ).data,

  setDistribution: async (token: string, name: string, body: PluginDistributionInput, etag: string) =>
    (
      await sdk.setSystemPluginDistribution({
        ...options(token),
        path: { name },
        body,
        headers: { ...options(token).headers, 'If-Match': etag },
      })
    ).data,

  updateSubscription: async (token: string, name: string, body: PluginSubscriptionInput, etag: string) =>
    (
      await sdk.updatePluginSubscription({
        ...options(token),
        path: { name },
        body,
        headers: { ...options(token).headers, 'If-Match': etag },
      })
    ).data,

  preflightVersion: async (token: string, name: string, version: string, scope: PluginAdminScope = 'organization') =>
    scope === 'system'
      ? (await sdk.preflightSystemPluginVersion({ ...options(token), path: { name, version } })).data
      : (await sdk.preflightPluginVersion({ ...options(token), path: { name, version } })).data,

  setVersionStatus: async (
    token: string,
    name: string,
    version: string,
    status: PluginVersionStatusInput['status'],
    scope: PluginAdminScope = 'organization',
  ) =>
    scope === 'system'
      ? (await sdk.setSystemPluginVersionStatus({ ...options(token), path: { name, version }, body: { status } })).data
      : (await sdk.setPluginVersionStatus({ ...options(token), path: { name, version }, body: { status } })).data,

  deleteVersion: async (token: string, name: string, version: string, scope: PluginAdminScope = 'organization') =>
    scope === 'system'
      ? (await sdk.deleteSystemPluginVersion({ ...options(token), path: { name, version } })).data
      : (await sdk.deletePluginVersion({ ...options(token), path: { name, version } })).data,

  deletePlugin: async (token: string, name: string, etag: string, scope: PluginAdminScope = 'organization') => {
    const config = {
      ...options(token),
      path: { name },
      headers: { ...options(token).headers, 'If-Match': etag },
    };
    if (scope === 'system') await sdk.deleteSystemPlugin(config);
    else await sdk.deletePlugin(config);
  },

  gc: async (token: string) => (await sdk.garbageCollectPlugins(options(token))).data,

  upload: async (
    token: string,
    file: File,
    signal: AbortSignal,
    progress: (sent: number, total: number) => void,
    scope: PluginAdminScope = 'organization',
    autoPublish = false,
  ): Promise<PackageUploadResult> => {
    const lower = file.name.toLowerCase();
    const format = lower.endsWith('.tar.gz') || lower.endsWith('.tgz') ? 'application/gzip' : 'application/zip';
    const config = {
      ...options(token, signal),
      body: file,
      query: autoPublish ? { publish: 'true' } : undefined,
      headers: { ...options(token).headers, 'Content-Type': format },
      timeout: 36 * 60 * 1000,
      onUploadProgress: (event: { loaded: number; total?: number }) => progress(event.loaded, event.total ?? file.size),
    };
    return scope === 'system'
      ? (await sdk.uploadSystemPluginPackage(config)).data
      : (await sdk.uploadPluginPackage(config)).data;
  },

  current: async (
    token: string,
    name: string,
    version: string,
    signal?: AbortSignal,
    scope: PluginAdminScope = 'organization',
  ) =>
    scope === 'system'
      ? (await sdk.getCurrentSystemPluginPackage({ ...options(token, signal), path: { name, version } })).data
      : (await sdk.getCurrentPluginPackage({ ...options(token, signal), path: { name, version } })).data,

  download: (
    token: string,
    name: string,
    version: string,
    sha: string,
    signal: AbortSignal,
    stream: boolean,
    scope: PluginAdminScope = 'organization',
    source: 'shared' | 'organization' = 'organization',
  ) => {
    const config = {
      ...options(token, signal),
      path: { name, version },
      headers: { ...options(token).headers, 'If-Match': `"${sha}"` },
      adapter: stream ? ('fetch' as const) : undefined,
      responseType: stream ? ('stream' as const) : ('blob' as const),
      timeout: 35 * 60 * 1000,
    };
    if (scope === 'system') return sdk.downloadSystemPluginPackage(config);
    return sdk.downloadOrgPluginPackage({
      ...config,
      query: { source },
    });
  },

  listPublishTokens: async (token: string, signal: AbortSignal, scope: PluginAdminScope = 'organization') =>
    scope === 'system'
      ? (await sdk.listSystemPluginPublishTokens(options(token, signal))).data
      : (await sdk.listPluginPublishTokens(options(token, signal))).data,

  createPublishToken: async (
    token: string,
    body: PluginPublishTokenCreateInput,
    scope: PluginAdminScope = 'organization',
  ) =>
    scope === 'system'
      ? (await sdk.createSystemPluginPublishToken({ ...options(token), body })).data
      : (await sdk.createPluginPublishToken({ ...options(token), body })).data,

  revokePublishToken: async (token: string, id: string, scope: PluginAdminScope = 'organization') => {
    if (scope === 'system') await sdk.revokeSystemPluginPublishToken({ ...options(token), path: { id } });
    else await sdk.revokePluginPublishToken({ ...options(token), path: { id } });
  },
};
