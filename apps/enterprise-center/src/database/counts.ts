import type { PoolClient } from 'pg';

export const TABLES = [
  'center_identity',
  'management_audit',
  'pgmigrations',
  'users',
  'organizations',
  'organization_members',
  'feedback',
  'desktop_releases',
  'desktop_release_targets',
  'providers',
  'model_fixed_configs',
  'model_settings',
  'organization_models',
  'llm_recording_settings',
  'llm_calls',
  'custom_agents',
  'plugins',
  'plugin_packages',
  'organization_plugin_subscriptions',
  'plugin_publish_tokens',
  'host_devices',
  'host_device_users',
] as const;

/** 只用于显式维护命令/验收的行数报告；普通启动不扫描业务数据。 */
export async function counts(client: PoolClient): Promise<Record<string, string>> {
  const result: Record<string, string> = {};
  for (const table of TABLES)
    result[table] = (await client.query<{ count: string }>(`SELECT count(*) FROM public.${table}`)).rows[0]!.count;
  return result;
}
