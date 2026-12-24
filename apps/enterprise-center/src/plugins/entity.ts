import { Column, Entity, PrimaryColumn, PrimaryGeneratedColumn } from 'typeorm';
import type { IconExt, IconMime } from './icons.js';
import type { PluginCategory, PluginManifest } from './manifest.js';

export type PluginScope = 'system' | 'organization';
export type PluginDistributionMode = 'disabled' | 'all' | 'selected';
export type PluginPackageStatus = 'draft' | 'published' | 'yanked';

/** 插件本体记录：统一承载系统共享插件（scope='system'）与组织私有插件（scope='organization'）。 */
@Entity({ schema: 'public', name: 'plugins', synchronize: false })
export class PluginEntity {
  @PrimaryGeneratedColumn('uuid') id!: string;
  @Column('text') scope!: PluginScope;
  @Column({ type: 'uuid', nullable: true }) organization_id!: string | null;
  @Column('text') name!: string;
  @Column('text') display_name!: string;
  @Column('text') description!: string;
  @Column('text') publication!: 'unpublished' | 'listed' | 'deprecated';
  @Column({ type: 'text', nullable: true }) override_display_name!: string | null;
  @Column({ type: 'text', nullable: true }) override_description!: string | null;
  @Column({ type: 'text', nullable: true }) override_category!: PluginCategory | null;
  @Column({ type: 'jsonb', nullable: true }) override_tags!: string[] | null;
  @Column({ type: 'text', nullable: true }) override_icon_sha256!: string | null;
  @Column({ type: 'text', nullable: true }) override_icon_ext!: IconExt | null;
  @Column({ type: 'text', nullable: true }) override_icon_mime!: IconMime | null;
  @Column('boolean') featured!: boolean;
  @Column('integer') sort_order!: number;
  @Column('text') distribution_mode!: PluginDistributionMode;
  @Column('timestamptz') created_at!: Date;
  @Column('timestamptz') updated_at!: Date;
}

/** 每个插件版本包记录：承载三态生命周期（draft/published/yanked）与自动提取图标摘要。 */
@Entity({ schema: 'public', name: 'plugin_packages', synchronize: false })
export class PluginPackageEntity {
  @PrimaryColumn('uuid') plugin_id!: string;
  @PrimaryColumn('text') version!: string;
  @Column({ type: 'uuid', nullable: true }) organization_id!: string | null;
  @Column('text') plugin_name!: string;
  @Column('jsonb') manifest!: PluginManifest;
  @Column('text') archive_format!: 'zip' | 'tar_gzip';
  @Column('text') sha256!: string;
  @Column('bigint') size_bytes!: string;
  @Column('text') status!: PluginPackageStatus;
  @Column({ type: 'timestamptz', nullable: true }) published_at!: Date | null;
  @Column({ type: 'timestamptz', nullable: true }) yanked_at!: Date | null;
  @Column({ type: 'text', nullable: true }) icon_sha256!: string | null;
  @Column({ type: 'text', nullable: true }) icon_ext!: IconExt | null;
  @Column({ type: 'text', nullable: true }) icon_mime!: IconMime | null;
  @Column('timestamptz') created_at!: Date;
  @Column('timestamptz') updated_at!: Date;
}

/** 组织消费平台共享插件的轻量订阅、锁版与轻运营覆写记录。 */
@Entity({ schema: 'public', name: 'organization_plugin_subscriptions', synchronize: false })
export class OrganizationPluginSubscriptionEntity {
  @PrimaryColumn('uuid') organization_id!: string;
  @PrimaryColumn('uuid') plugin_id!: string;
  @Column('boolean') authorized!: boolean;
  @Column('boolean') enabled!: boolean;
  @Column({ type: 'text', nullable: true }) pinned_version!: string | null;
  @Column({ type: 'boolean', nullable: true }) featured!: boolean | null;
  @Column({ type: 'integer', nullable: true }) sort_order!: number | null;
  @Column({ type: 'text', nullable: true }) override_display_name!: string | null;
  @Column({ type: 'text', nullable: true }) override_description!: string | null;
  @Column({ type: 'text', nullable: true }) override_category!: PluginCategory | null;
  @Column({ type: 'jsonb', nullable: true }) override_tags!: string[] | null;
  @Column({ type: 'text', nullable: true }) override_icon_sha256!: string | null;
  @Column({ type: 'text', nullable: true }) override_icon_ext!: IconExt | null;
  @Column({ type: 'text', nullable: true }) override_icon_mime!: IconMime | null;
  @Column('timestamptz') created_at!: Date;
  @Column('timestamptz') updated_at!: Date;
}

/** 受限插件发布凭据（F04）：只存哈希与最小权限范围，不赋予其他管理权限。 */
@Entity({ schema: 'public', name: 'plugin_publish_tokens', synchronize: false })
export class PluginPublishTokenEntity {
  @PrimaryGeneratedColumn('uuid') id!: string;
  @Column('text') scope!: PluginScope;
  @Column({ type: 'uuid', nullable: true }) organization_id!: string | null;
  @Column('text') name!: string;
  @Column('text') token_prefix!: string;
  @Column('text') token_hash!: string;
  @Column('jsonb') allowed_plugins!: string[];
  @Column('boolean') allow_publish!: boolean;
  @Column('bigint') created_by_user_id!: string;
  @Column({ type: 'timestamptz', nullable: true }) expires_at!: Date | null;
  @Column({ type: 'timestamptz', nullable: true }) revoked_at!: Date | null;
  @Column({ type: 'timestamptz', nullable: true }) last_used_at!: Date | null;
  @Column('timestamptz') created_at!: Date;
}
