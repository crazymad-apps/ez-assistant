import { ApiProperty, ApiPropertyOptional } from '@nestjs/swagger';
import { PLUGIN_CATEGORIES } from '../plugins/manifest.js';
import type { PluginCategory } from '../plugins/manifest.js';

export class PluginPlatform {
  @ApiProperty({ enum: ['macos', 'windows', 'linux'] }) os!: 'macos' | 'windows' | 'linux';
  @ApiProperty({ enum: ['x64', 'arm64'] }) arch!: 'x64' | 'arm64';
}

export class PluginUiEntrySummary {
  @ApiProperty() id!: string;
  @ApiProperty() title!: string;
  @ApiProperty({ enum: ['card', 'app'] }) kind!: 'card' | 'app';
}

export class PluginUiSummary {
  @ApiProperty({ type: Number }) app_count!: number;
  @ApiProperty({ type: Number }) card_count!: number;
  @ApiProperty({ type: [PluginUiEntrySummary] }) entries!: PluginUiEntrySummary[];
}

export class PackageUploadResult {
  @ApiProperty() name!: string;
  @ApiProperty() version!: string;
  @ApiProperty({ type: [PluginPlatform] }) platforms!: PluginPlatform[];
  @ApiProperty({ enum: ['zip', 'tar_gzip'] }) archive_format!: 'zip' | 'tar_gzip';
  @ApiProperty() sha256!: string;
  @ApiProperty({ type: Number }) size_bytes!: number;
  @ApiProperty({ enum: ['created', 'replaced', 'unchanged'] }) result!: 'created' | 'replaced' | 'unchanged';
  @ApiProperty({ enum: ['draft', 'published', 'yanked'] }) status!: 'draft' | 'published' | 'yanked';
  @ApiPropertyOptional() icon_sha256?: string;
}

export class PackageCurrent {
  @ApiProperty() name!: string;
  @ApiProperty() version!: string;
  @ApiProperty({ type: [PluginPlatform] }) platforms!: PluginPlatform[];
  @ApiProperty({ enum: ['zip', 'tar_gzip'] }) archive_format!: 'zip' | 'tar_gzip';
  @ApiProperty() sha256!: string;
  @ApiProperty({ type: Number }) size_bytes!: number;
  @ApiProperty({ enum: ['draft', 'published', 'yanked'] }) status!: 'draft' | 'published' | 'yanked';
}

export class PluginVersionSummary {
  @ApiProperty() version!: string;
  @ApiProperty({ type: [PluginPlatform] }) platforms!: PluginPlatform[];
  @ApiProperty() min_host_version!: string;
  @ApiProperty({ type: [String] }) skills!: string[];
  @ApiProperty({ type: [String] }) mcp!: string[];
  @ApiProperty({ enum: ['zip', 'tar_gzip'] }) archive_format!: 'zip' | 'tar_gzip';
  @ApiProperty() sha256!: string;
  @ApiProperty({ type: Number }) size_bytes!: number;
  @ApiProperty({ enum: ['draft', 'published', 'yanked'] }) status!: 'draft' | 'published' | 'yanked';
  @ApiPropertyOptional() published_at?: string;
  @ApiPropertyOptional() yanked_at?: string;
  @ApiPropertyOptional({ type: PluginUiSummary }) ui_summary?: PluginUiSummary;
  @ApiPropertyOptional({ enum: [...PLUGIN_CATEGORIES] }) category?: PluginCategory;
  @ApiPropertyOptional({ type: [String] }) tags?: string[];
  @ApiPropertyOptional() release_notes?: string;
  @ApiPropertyOptional() author?: string;
  @ApiPropertyOptional() homepage?: string;
  @ApiPropertyOptional() icon_sha256?: string;
  @ApiPropertyOptional() icon_mime?: string;
}

export class PluginConfigurationRequirement {
  @ApiProperty() name!: string;
  @ApiProperty() label!: string;
  @ApiProperty() required!: boolean;
  @ApiProperty() secret!: boolean;
}

export class PluginExternalSoftwareRequirement {
  @ApiProperty() name!: string;
  @ApiProperty() display_name!: string;
  @ApiProperty() instructions!: string;
  @ApiPropertyOptional() download_url?: string;
  @ApiPropertyOptional({ type: [PluginPlatform] }) platforms?: PluginPlatform[];
}

export class PluginUiEntryDetail {
  @ApiProperty() id!: string;
  @ApiProperty() title!: string;
  @ApiProperty({ enum: ['card', 'app'] }) kind!: 'card' | 'app';
  @ApiProperty({ type: [String] }) capabilities!: string[];
  @ApiPropertyOptional() icon?: string;
}

export class PluginVersionDetail extends PluginVersionSummary {
  @ApiProperty() updated_at!: string;
  @ApiProperty({ type: [PluginConfigurationRequirement] }) configuration!: PluginConfigurationRequirement[];
  @ApiProperty({ type: [PluginExternalSoftwareRequirement] }) external_software!: PluginExternalSoftwareRequirement[];
  @ApiProperty({ type: [PluginUiEntryDetail] }) ui_entries!: PluginUiEntryDetail[];
}

export class PluginResolvedPackage extends PluginVersionSummary {
  @ApiProperty() name!: string;
}

export class PluginMetadataOverrides {
  @ApiPropertyOptional({ type: String, nullable: true }) display_name!: string | null;
  @ApiPropertyOptional({ type: String, nullable: true }) description!: string | null;
  @ApiPropertyOptional({ enum: [...PLUGIN_CATEGORIES], nullable: true }) category!: PluginCategory | null;
  @ApiPropertyOptional({ type: [String], nullable: true }) tags!: string[] | null;
  @ApiPropertyOptional({ type: String, nullable: true }) icon_sha256!: string | null;
}

export class PluginSourceMetadata {
  @ApiProperty() display_name!: string;
  @ApiProperty() description!: string;
  @ApiPropertyOptional({ enum: [...PLUGIN_CATEGORIES] }) category?: PluginCategory;
  @ApiProperty({ type: [String] }) tags!: string[];
  @ApiPropertyOptional() author?: string;
  @ApiPropertyOptional() homepage?: string;
  @ApiPropertyOptional() icon_sha256?: string;
}

export class PluginOrganizationGrant {
  @ApiProperty() organization_id!: string;
  @ApiProperty() organization_name!: string;
  @ApiProperty() authorized!: boolean;
  @ApiProperty() enabled!: boolean;
  @ApiPropertyOptional({ type: String, nullable: true }) pinned_version!: string | null;
  @ApiProperty() has_private_conflict!: boolean;
}

export class PluginSubscriptionView {
  @ApiProperty() enabled!: boolean;
  @ApiPropertyOptional({ type: String, nullable: true }) pinned_version!: string | null;
  @ApiPropertyOptional({ type: Boolean, nullable: true }) featured!: boolean | null;
  @ApiPropertyOptional({ type: Number, nullable: true }) sort_order!: number | null;
  @ApiPropertyOptional({ type: String, nullable: true }) override_display_name!: string | null;
  @ApiPropertyOptional({ type: String, nullable: true }) override_description!: string | null;
  @ApiPropertyOptional({ enum: [...PLUGIN_CATEGORIES], nullable: true }) override_category!: PluginCategory | null;
  @ApiPropertyOptional({ type: [String], nullable: true }) override_tags!: string[] | null;
  @ApiPropertyOptional({ type: String, nullable: true }) override_icon_sha256!: string | null;
  @ApiProperty() platform_featured!: boolean;
  @ApiProperty({ type: Number }) platform_sort_order!: number;
  @ApiProperty() pinned_version_unavailable!: boolean;
}

export class PluginRecord {
  @ApiProperty() name!: string;
  @ApiProperty() display_name!: string;
  @ApiProperty() description!: string;
  @ApiProperty({ enum: ['unpublished', 'listed', 'deprecated'] }) publication!:
    'unpublished' | 'listed' | 'deprecated';
  @ApiProperty({ enum: ['shared', 'organization'] }) source!: 'shared' | 'organization';
  @ApiPropertyOptional({ enum: [...PLUGIN_CATEGORIES] }) category?: PluginCategory;
  @ApiProperty({ type: [String] }) tags!: string[];
  @ApiProperty() featured!: boolean;
  @ApiProperty({ type: Number }) sort_order!: number;
  @ApiPropertyOptional() icon_sha256?: string;
  @ApiPropertyOptional() icon_mime?: string;
  @ApiPropertyOptional() author?: string;
  @ApiPropertyOptional() homepage?: string;
  @ApiPropertyOptional({ enum: ['disabled', 'all', 'selected'] }) distribution_mode?: 'disabled' | 'all' | 'selected';
  @ApiPropertyOptional({ type: Number }) authorized_organization_count?: number;
  @ApiPropertyOptional() org_enabled?: boolean;
  @ApiPropertyOptional({ type: String, nullable: true }) pinned_version?: string | null;
  @ApiPropertyOptional() pinned_version_unavailable?: boolean;
  @ApiPropertyOptional() conflict_with_shared?: boolean;
  @ApiProperty() updated_at!: string;
  @ApiProperty({ type: [PluginVersionSummary] }) versions!: PluginVersionSummary[];
}

export class PluginDetail extends PluginRecord {
  @ApiProperty({ type: [PluginVersionDetail] }) declare versions: PluginVersionDetail[];
  @ApiProperty({ type: [String] }) dependent_agents!: string[];
  @ApiProperty({ type: PluginSourceMetadata }) source_metadata!: PluginSourceMetadata;
  @ApiProperty({ type: PluginMetadataOverrides }) overrides!: PluginMetadataOverrides;
  @ApiPropertyOptional({ type: [PluginOrganizationGrant] }) organizations?: PluginOrganizationGrant[];
  @ApiPropertyOptional({ type: PluginSubscriptionView }) subscription?: PluginSubscriptionView;
}

export class PluginDescriptionInput {
  @ApiPropertyOptional({ type: String, nullable: true }) display_name?: string | null;
  @ApiPropertyOptional({ type: String, nullable: true }) description?: string | null;
  @ApiPropertyOptional({ enum: [...PLUGIN_CATEGORIES], nullable: true }) category?: PluginCategory | null;
  @ApiPropertyOptional({ type: [String], nullable: true }) tags?: string[] | null;
  @ApiPropertyOptional({ type: Boolean }) featured?: boolean;
  @ApiPropertyOptional({ type: Number }) sort_order?: number;
  @ApiPropertyOptional({ type: Boolean }) clear_icon_override?: boolean;
}

export class PluginPublicationInput {
  @ApiProperty() listed!: boolean;
}

export class PluginDistributionInput {
  @ApiProperty({ enum: ['disabled', 'all', 'selected'] }) mode!: 'disabled' | 'all' | 'selected';
  @ApiPropertyOptional({ type: [String] }) organization_ids?: string[];
}

export class PluginSubscriptionInput {
  @ApiProperty() enabled!: boolean;
  @ApiPropertyOptional({ type: String, nullable: true }) pinned_version?: string | null;
  @ApiPropertyOptional({ type: Boolean, nullable: true }) featured?: boolean | null;
  @ApiPropertyOptional({ type: Number, nullable: true }) sort_order?: number | null;
  @ApiPropertyOptional({ type: String, nullable: true }) override_display_name?: string | null;
  @ApiPropertyOptional({ type: String, nullable: true }) override_description?: string | null;
  @ApiPropertyOptional({ enum: [...PLUGIN_CATEGORIES], nullable: true }) override_category?: PluginCategory | null;
  @ApiPropertyOptional({ type: [String], nullable: true }) override_tags?: string[] | null;
  @ApiPropertyOptional({ type: Boolean }) clear_icon_override?: boolean;
}

export class PluginVersionStatusInput {
  @ApiProperty({ enum: ['published', 'yanked'] }) status!: 'published' | 'yanked';
}

export class PluginPreflightAgentImpact {
  @ApiProperty() agent_name!: string;
  @ApiPropertyOptional() organization_name?: string;
  @ApiProperty({ type: [String] }) missing_skills!: string[];
  @ApiProperty({ type: [String] }) missing_mcp!: string[];
}

export class PluginPreflightReport {
  @ApiProperty() version!: string;
  @ApiPropertyOptional() previous_published_version?: string;
  @ApiProperty({ type: [PluginPlatform] }) dropped_platforms!: PluginPlatform[];
  @ApiProperty({ type: [PluginPreflightAgentImpact] }) impacted_agents!: PluginPreflightAgentImpact[];
  @ApiProperty() has_warnings!: boolean;
}

export class PluginGcResult {
  @ApiProperty({ type: Number }) removed_packages!: number;
  @ApiProperty({ type: Number }) removed_icons!: number;
  @ApiProperty({ type: Number }) freed_bytes!: number;
}

export class PluginPublishTokenRecord {
  @ApiProperty() id!: string;
  @ApiProperty({ enum: ['system', 'organization'] }) scope!: 'system' | 'organization';
  @ApiProperty() name!: string;
  @ApiProperty() token_prefix!: string;
  @ApiProperty({ type: [String] }) allowed_plugins!: string[];
  @ApiProperty() allow_publish!: boolean;
  @ApiPropertyOptional({ type: String, nullable: true }) expires_at!: string | null;
  @ApiPropertyOptional({ type: String, nullable: true }) revoked_at!: string | null;
  @ApiPropertyOptional({ type: String, nullable: true }) last_used_at!: string | null;
  @ApiProperty() created_at!: string;
}

export class PluginPublishTokenCreateInput {
  @ApiProperty() name!: string;
  @ApiPropertyOptional({ type: [String], default: [] }) allowed_plugins?: string[];
  @ApiPropertyOptional({ type: Boolean, default: false }) allow_publish?: boolean;
  @ApiPropertyOptional({ type: Number, description: '有效天数（1~365，省略表示不过期）' }) expires_in_days?: number;
}

export class PluginPublishTokenCreated extends PluginPublishTokenRecord {
  @ApiProperty({ description: '明文发布凭据，仅创建时返回一次' }) token!: string;
}

export class PluginResolveInput {
  @ApiProperty({ enum: ['macos', 'windows', 'linux'] }) os!: PluginPlatform['os'];
  @ApiProperty({ enum: ['x64', 'arm64'] }) arch!: PluginPlatform['arch'];
  @ApiProperty() host_version!: string;
  @ApiPropertyOptional() installed_version?: string;
  @ApiPropertyOptional({ type: [String], default: [] }) required_skills?: string[];
  @ApiPropertyOptional({ type: [String], default: [] }) required_mcp?: string[];
}

export class PluginResolution {
  @ApiProperty({ type: PluginResolvedPackage }) package!: PluginResolvedPackage;
  @ApiProperty() update_available!: boolean;
}
