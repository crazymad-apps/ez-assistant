-- Up Migration
-- v0.38.0：升级为系统/组织两级插件库、三态版本生命周期、源码基准+可空差量覆写、图标资产及受限发布凭据。

-- 1. 升级 public.plugins：引入稳定代理主键 id、scope 作用域、轻运营覆写层与平台分发策略。
ALTER TABLE public.plugins
  ADD COLUMN id uuid NOT NULL DEFAULT gen_random_uuid(),
  ADD COLUMN scope text NOT NULL DEFAULT 'organization'
    CHECK (scope IN ('system', 'organization')),
  ADD COLUMN override_display_name text,
  ADD COLUMN override_description text,
  ADD COLUMN override_category text
    CHECK (override_category IS NULL OR override_category IN (
      'productivity', 'development', 'data', 'design', 'marketing', 'operations', 'communication', 'other'
    )),
  ADD COLUMN override_tags jsonb
    CHECK (override_tags IS NULL OR jsonb_typeof(override_tags) = 'array'),
  ADD COLUMN override_icon_sha256 text
    CHECK (override_icon_sha256 IS NULL OR override_icon_sha256 ~ '^[0-9a-f]{64}$'),
  ADD COLUMN override_icon_ext text
    CHECK (override_icon_ext IS NULL OR override_icon_ext IN ('png', 'webp', 'svg')),
  ADD COLUMN override_icon_mime text
    CHECK (override_icon_mime IS NULL OR override_icon_mime IN ('image/png', 'image/webp', 'image/svg+xml')),
  ADD COLUMN featured boolean NOT NULL DEFAULT false,
  ADD COLUMN sort_order integer NOT NULL DEFAULT 0,
  ADD COLUMN distribution_mode text NOT NULL DEFAULT 'disabled'
    CHECK (distribution_mode IN ('disabled', 'all', 'selected'));

ALTER TABLE public.plugins
  ADD CONSTRAINT plugins_override_icon_triplet_check CHECK (
    (override_icon_sha256 IS NULL) = (override_icon_ext IS NULL)
    AND (override_icon_sha256 IS NULL) = (override_icon_mime IS NULL)
  ),
  ADD CONSTRAINT plugins_distribution_scope_check CHECK (
    scope = 'system' OR distribution_mode = 'disabled'
  );

-- 保留管理员历史手工编辑过的显示名称或说明，防止升级为源码基准后丢失既有定制文案。
UPDATE public.plugins p
SET
  override_display_name = CASE
    WHEN latest.manifest_display_name IS NOT NULL AND p.display_name <> latest.manifest_display_name
      THEN p.display_name
    ELSE NULL
  END,
  override_description = CASE
    WHEN latest.manifest_description IS NOT NULL AND p.description <> latest.manifest_description
      THEN p.description
    ELSE NULL
  END
FROM (
  SELECT DISTINCT ON (organization_id, plugin_name)
    organization_id,
    plugin_name,
    manifest->>'display_name' AS manifest_display_name,
    manifest->>'description' AS manifest_description
  FROM public.plugin_packages
  ORDER BY organization_id, plugin_name, updated_at DESC, version DESC
) AS latest
WHERE p.organization_id = latest.organization_id
  AND p.name = latest.plugin_name;

-- 2. 升级 public.plugin_packages：外键切换至 plugin_id，引入版本三态状态与提取图标元数据。
ALTER TABLE public.plugin_packages
  ADD COLUMN plugin_id uuid,
  ADD COLUMN status text NOT NULL DEFAULT 'draft'
    CHECK (status IN ('draft', 'published', 'yanked')),
  ADD COLUMN published_at timestamptz,
  ADD COLUMN yanked_at timestamptz,
  ADD COLUMN icon_sha256 text
    CHECK (icon_sha256 IS NULL OR icon_sha256 ~ '^[0-9a-f]{64}$'),
  ADD COLUMN icon_ext text
    CHECK (icon_ext IS NULL OR icon_ext IN ('png', 'webp', 'svg')),
  ADD COLUMN icon_mime text
    CHECK (icon_mime IS NULL OR icon_mime IN ('image/png', 'image/webp', 'image/svg+xml'));

ALTER TABLE public.plugin_packages
  ADD CONSTRAINT plugin_packages_icon_triplet_check CHECK (
    (icon_sha256 IS NULL) = (icon_ext IS NULL)
    AND (icon_sha256 IS NULL) = (icon_mime IS NULL)
  );

-- 历史已上架或曾上架后下架的插件，其历史包保留为 published，由 plugins.publication 继续控制下架隔离，
-- 以便管理员后续随时一键重新上架，无需逐个版本恢复发布。
UPDATE public.plugin_packages pkg
SET
  plugin_id = p.id,
  status = CASE
    WHEN p.publication IN ('listed', 'deprecated') THEN 'published'
    ELSE 'draft'
  END,
  published_at = CASE WHEN p.publication IN ('listed', 'deprecated') THEN pkg.updated_at ELSE NULL END,
  yanked_at = NULL
FROM public.plugins p
WHERE pkg.organization_id = p.organization_id
  AND pkg.plugin_name = p.name;

ALTER TABLE public.plugin_packages
  DROP CONSTRAINT plugin_packages_organization_id_plugin_name_fkey,
  DROP CONSTRAINT plugin_packages_pkey,
  ALTER COLUMN plugin_id SET NOT NULL,
  ALTER COLUMN organization_id DROP NOT NULL;

ALTER TABLE public.plugins
  DROP CONSTRAINT plugins_pkey,
  ALTER COLUMN organization_id DROP NOT NULL,
  ADD PRIMARY KEY (id),
  ADD CONSTRAINT plugins_scope_organization_check CHECK (
    (scope = 'system' AND organization_id IS NULL)
    OR (scope = 'organization' AND organization_id IS NOT NULL)
  );

CREATE UNIQUE INDEX plugins_system_name_uidx
  ON public.plugins(name)
  WHERE scope = 'system';

CREATE UNIQUE INDEX plugins_organization_name_uidx
  ON public.plugins(organization_id, name)
  WHERE scope = 'organization';

ALTER TABLE public.plugin_packages
  ADD PRIMARY KEY (plugin_id, version),
  ADD CONSTRAINT plugin_packages_plugin_id_fkey
    FOREIGN KEY (plugin_id) REFERENCES public.plugins(id) ON DELETE CASCADE;

CREATE INDEX plugin_packages_plugin_status_idx
  ON public.plugin_packages(plugin_id, status);

-- 3. 新增组织消费平台共享插件的轻量授权、启停、锁版与轻运营覆写表。
CREATE TABLE public.organization_plugin_subscriptions (
  organization_id uuid NOT NULL REFERENCES public.organizations(id) ON DELETE CASCADE,
  plugin_id uuid NOT NULL REFERENCES public.plugins(id) ON DELETE CASCADE,
  authorized boolean NOT NULL DEFAULT false,
  enabled boolean NOT NULL DEFAULT true,
  pinned_version text,
  featured boolean,
  sort_order integer,
  override_display_name text,
  override_description text,
  override_category text
    CHECK (override_category IS NULL OR override_category IN (
      'productivity', 'development', 'data', 'design', 'marketing', 'operations', 'communication', 'other'
    )),
  override_tags jsonb
    CHECK (override_tags IS NULL OR jsonb_typeof(override_tags) = 'array'),
  override_icon_sha256 text
    CHECK (override_icon_sha256 IS NULL OR override_icon_sha256 ~ '^[0-9a-f]{64}$'),
  override_icon_ext text
    CHECK (override_icon_ext IS NULL OR override_icon_ext IN ('png', 'webp', 'svg')),
  override_icon_mime text
    CHECK (override_icon_mime IS NULL OR override_icon_mime IN ('image/png', 'image/webp', 'image/svg+xml')),
  created_at timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
  updated_at timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
  PRIMARY KEY (organization_id, plugin_id),
  CONSTRAINT organization_plugin_subscriptions_icon_triplet_check CHECK (
    (override_icon_sha256 IS NULL) = (override_icon_ext IS NULL)
    AND (override_icon_sha256 IS NULL) = (override_icon_mime IS NULL)
  )
);

CREATE INDEX organization_plugin_subscriptions_plugin_idx
  ON public.organization_plugin_subscriptions(plugin_id, authorized, enabled);

-- 4. 新增受限插件发布凭据表（F04：只存 SHA-256 摘要，作用域与插件白名单强约束）。
CREATE TABLE public.plugin_publish_tokens (
  id uuid PRIMARY KEY DEFAULT gen_random_uuid(),
  scope text NOT NULL CHECK (scope IN ('system', 'organization')),
  organization_id uuid REFERENCES public.organizations(id) ON DELETE CASCADE,
  name text NOT NULL,
  token_prefix text NOT NULL,
  token_hash text NOT NULL UNIQUE CHECK (token_hash ~ '^[0-9a-f]{64}$'),
  allowed_plugins jsonb NOT NULL DEFAULT '[]'::jsonb CHECK (jsonb_typeof(allowed_plugins) = 'array'),
  allow_publish boolean NOT NULL DEFAULT false,
  created_by_user_id bigint NOT NULL,
  expires_at timestamptz,
  revoked_at timestamptz,
  last_used_at timestamptz,
  created_at timestamptz NOT NULL DEFAULT CURRENT_TIMESTAMP,
  CHECK (
    (scope = 'system' AND organization_id IS NULL)
    OR (scope = 'organization' AND organization_id IS NOT NULL)
  )
);

CREATE INDEX plugin_publish_tokens_scope_idx
  ON public.plugin_publish_tokens(scope, organization_id, created_at DESC);

-- Down Migration
-- 回退必须恢复已验证的数据库与插件存储根备份，不自动删除用户数据。
DO $$ BEGIN RAISE EXCEPTION 'Restore a verified matching backup to downgrade'; END $$;
