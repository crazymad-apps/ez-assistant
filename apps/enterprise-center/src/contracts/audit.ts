import { ApiProperty, ApiPropertyOptional } from '@nestjs/swagger';
import { ModelSelection } from './models.js';
import { PluginPlatform } from './plugins.js';
import { feedbackStatuses } from './feedback.js';
import type { FeedbackStatus } from './feedback.js';
import { PageQuery } from './users.js';

export class AuditQuery extends PageQuery {
  @ApiPropertyOptional({
    type: 'integer',
    format: 'int32',
    minimum: 1,
    maximum: 2147483647,
    description: '按审计记录 ID 精确查询，供详情路由直接加载',
  })
  readonly id?: number;
  @ApiPropertyOptional({ type: String, format: 'date-time', description: 'UTC ISO 8601 起始时间（含），须以 Z 结尾' })
  readonly from?: string;
  @ApiPropertyOptional({ type: String, format: 'date-time', description: 'UTC ISO 8601 结束时间（不含），须以 Z 结尾' })
  readonly to?: string;
  @ApiPropertyOptional({ type: 'integer', format: 'int32', minimum: 1, maximum: 2147483647 })
  readonly actor_user_id?: number;
  @ApiPropertyOptional({ type: String, pattern: '^[a-z_]{1,64}$' }) readonly action?: string;
  @ApiPropertyOptional({ type: Boolean }) readonly success?: boolean;
}
export class AuditUserFields {
  @ApiPropertyOptional({ type: String }) readonly display_name?: string;
  @ApiPropertyOptional({ enum: ['user', 'admin', 'system_admin'] }) readonly role?: 'user' | 'admin' | 'system_admin';
  @ApiPropertyOptional({ type: Boolean }) readonly enabled?: boolean;
}
export class AuditDetails {
  @ApiPropertyOptional({ type: String }) target?: string;
  @ApiPropertyOptional({ enum: ['published', 'withdrawn'] }) release_publication?: 'published' | 'withdrawn';
  @ApiPropertyOptional({ type: String, format: 'uuid' }) feedback_id?: string;
  @ApiPropertyOptional({ enum: feedbackStatuses }) status?: FeedbackStatus;
  @ApiPropertyOptional({ enum: feedbackStatuses }) previous_status?: FeedbackStatus;
  @ApiPropertyOptional({ type: String }) name?: string;
  @ApiPropertyOptional({ type: String }) version?: string;
  @ApiPropertyOptional({ type: [PluginPlatform] }) platforms?: PluginPlatform[];
  @ApiPropertyOptional({ enum: ['created', 'replaced', 'unchanged'] }) result?: 'created' | 'replaced' | 'unchanged';
  @ApiPropertyOptional({ enum: ['unpublished', 'listed', 'deprecated'] })
  publication?: 'unpublished' | 'listed' | 'deprecated';
  @ApiPropertyOptional({ enum: ['disabled', 'all', 'selected'] })
  distribution_mode?: 'disabled' | 'all' | 'selected';
  @ApiPropertyOptional({ enum: ['draft', 'published', 'yanked'] })
  version_status?: 'draft' | 'published' | 'yanked';
  @ApiPropertyOptional({ type: String, pattern: '^[0-9a-f]{64}$' }) sha256?: string;
  @ApiPropertyOptional({ type: String, pattern: '^[0-9a-f]{64}$' }) previous_sha256?: string;
  @ApiPropertyOptional({ type: Number, minimum: 0, maximum: 256 }) skill_count?: number;
  @ApiPropertyOptional({ type: Number, minimum: 0, maximum: 256 }) mcp_count?: number;
  @ApiPropertyOptional({ type: String, format: 'uuid' }) device_id?: string;
  @ApiPropertyOptional({ type: String, format: 'uuid' }) call_id?: string;
  @ApiPropertyOptional({ enum: ['request', 'response', 'upstream_failure'] }) side?:
    'request' | 'response' | 'upstream_failure';
  @ApiPropertyOptional({ enum: ['off', 'anomalies', 'all'] }) mode?: 'off' | 'anomalies' | 'all';
  @ApiPropertyOptional({ type: Boolean }) enabled?: boolean;
  @ApiPropertyOptional({ type: Number }) content_retention_days?: number;
  @ApiPropertyOptional({ type: Number }) index_retention_days?: number;
  @ApiPropertyOptional({ type: String, format: 'uuid' }) provider_instance_id?: string;
  @ApiPropertyOptional({ type: String }) model_id?: string;
  @ApiPropertyOptional({ type: Number, minimum: 0 }) model_count?: number;
  @ApiPropertyOptional({ type: Boolean }) allow_member_selection?: boolean;
  @ApiPropertyOptional({ type: Number, minimum: 0 }) count?: number;
  @ApiPropertyOptional({ type: ModelSelection, nullable: true }) default_model?: ModelSelection | null;
  @ApiPropertyOptional({ type: String, nullable: true }) public_origin?: string | null;
  @ApiPropertyOptional({ type: AuditUserFields }) before?: AuditUserFields;
  @ApiPropertyOptional({ type: AuditUserFields }) after?: AuditUserFields;
}
export class AuditRecord {
  @ApiProperty({ type: 'integer', format: 'int32', minimum: 1, maximum: 2147483647 }) readonly id!: number;
  @ApiProperty({ type: String, format: 'date-time' }) readonly occurred_at!: string;
  @ApiProperty({ type: 'integer', format: 'int32', minimum: 1, maximum: 2147483647, nullable: true })
  readonly actor_user_id!: number | null;
  @ApiProperty({ type: 'integer', format: 'int32', minimum: 1, maximum: 2147483647, nullable: true })
  readonly target_user_id!: number | null;
  @ApiProperty({ type: String, nullable: true, description: '关联操作者的登录用户名；未认证或关联用户不存在时为空' })
  readonly actor_username!: string | null;
  @ApiProperty({ type: String, nullable: true, description: '关联目标用户的登录用户名；无目标或关联用户不存在时为空' })
  readonly target_username!: string | null;
  @ApiProperty({ type: String }) readonly action!: string;
  @ApiProperty({ type: Boolean }) readonly success!: boolean;
  @ApiProperty({ type: String, nullable: true }) readonly reason_code!: string | null;
  @ApiProperty({ type: String, format: 'uuid' }) readonly request_id!: string;
  @ApiProperty({ type: AuditDetails }) readonly details!: AuditDetails;
}
export class AuditPage {
  @ApiProperty({ type: [AuditRecord] }) readonly items!: AuditRecord[];
  @ApiProperty({ type: Number, minimum: 0 }) readonly total!: number;
  @ApiProperty({ type: Number }) readonly limit!: number;
  @ApiProperty({ type: Number }) readonly offset!: number;
}
